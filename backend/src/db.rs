use crate::{plan::Plan, recorder};
use rusqlite::Connection;
use std::path::Path;

/// Seconds between a `history` row's start and end that its video lacks (gaps that weren't filled), an SQL
/// expression; a missed start (`head`) lies before the start and doesn't count. The video of one still recording ends with
/// its last part: the gap after that counts once a part follows.
macro_rules! missing {
    () => {
        "(SELECT COALESCE(SUM(MAX(0, MIN(to_at, COALESCE(history.ended_at,
             (SELECT MAX(COALESCE(p.ended_at, to_at)) FROM recording_parts p WHERE p.history_id = history.id), to_at))
             - MAX(from_at, history.started_at))), 0)
         FROM gaps WHERE history_id = history.id AND filled = 0)"
    };
}

/// A `history` row's span from start to end, in seconds, an SQL expression.
macro_rules! span_secs {
    () => {
        "(COALESCE(history.ended_at, history.started_at) - history.started_at)"
    };
}

/// How long a `history` row's video is, in seconds, an SQL expression: its span without the gaps that stay in it.
macro_rules! video_secs {
    () => {
        concat!("(", span_secs!(), " - ", missing!(), ")")
    };
}

/// When the recording `$id` last ended, as far as the wait for its stream goes, an SQL expression: at its last part's end (one
/// still open ends now), or with the gap after it, which runs to the last try that got no video.
macro_rules! last_end {
    ($id:literal) => {
        concat!(
            "(SELECT MAX(at) FROM (SELECT COALESCE(ended_at, unixepoch()) AS at FROM recording_parts WHERE history_id = ",
            $id,
            " UNION ALL SELECT to_at FROM gaps WHERE history_id = ",
            $id,
            "))"
        )
    };
}

/// Whether the `watch_progress` row `w` counts its `history` row as watched, an SQL condition: 90 % of the video seen.
/// Continue watching, the cards' Watched badge and the cleanup rule for watched recordings all go by it. One still
/// recording has no end, so no length yet.
macro_rules! watched {
    () => {
        concat!("(history.ended_at IS NOT NULL AND w.position >= 0.9 * ", video_secs!(), ")")
    };
}

/// Whether someone wants a `history` row's recording kept, an SQL condition: anyone starred it, or a share link that still
/// works has it or a clip of it. Neither the cleanup rules nor the minimum length take it then. A player's link is for
/// watching, not for keeping.
macro_rules! kept {
    () => {
        "(EXISTS(SELECT 1 FROM stars WHERE history_id = history.id)
          OR EXISTS(SELECT 1 FROM share_items i JOIN shares s ON s.id = i.share_id
                    WHERE i.history_id = history.id AND (s.expires_at IS NULL OR s.expires_at > unixepoch())))"
    };
}

/// Whether `w` counts its `history` row as started: past the first minute, not watched yet. Continue watching and the
/// Library's Started filter go by it.
macro_rules! started {
    () => {
        concat!("(w.position > 60 AND NOT ", watched!(), ")")
    };
}

/// Whether the recording `$id` was cut in the tables while its files aren't as they say yet (`cut::finish`), or its files
/// are on their way to the current folders (`relayout`), an SQL condition: a job with a `swap` in its `arg`. It counts for
/// both halves of a split; nothing else may work on, move or delete them meanwhile.
macro_rules! cut_pending {
    ($id:literal) => {
        concat!(
            "EXISTS(SELECT 1 FROM jobs c WHERE c.state != 'done' AND c.arg ->> '$.swap' IS NOT NULL AND ",
            $id,
            " IN (c.history_id, c.arg ->> '$.swap.second'))"
        )
    };
}

// up to one schedule of each kind per channel
const SCHEDULES: &str = "
CREATE TABLE IF NOT EXISTS schedules(
    login TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('current','next','always','planned')),
    quality TEXT NOT NULL,
    last_stream_id TEXT, -- stream this schedule records
    skip_stream_id TEXT, -- stream this schedule must not record; always: set = paused after a stop
    offline_since INTEGER, -- paused always: first offline poll, resumes after 5 minutes offline
    display_name TEXT, -- capitalized like on Twitch
    profile_image_url TEXT,
    plan TEXT, -- JSON plan::Plan, for kind 'planned'
    PRIMARY KEY(login, kind)
)";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS history(
    id INTEGER PRIMARY KEY,
    login TEXT NOT NULL,
    stream_id TEXT,
    title TEXT,
    quality TEXT,
    file TEXT,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    bytes INTEGER,
    status TEXT NOT NULL CHECK(status IN ('recording','processing','done','failed')),
    error TEXT,
    display_name TEXT
);";

// Each step upgrades the schema by one version; `PRAGMA user_version` counts the steps applied.
const STEPS: &[&str] = &[
    // 1: what was polled while recording (chapters, viewer graph) and the activity log
    "CREATE TABLE stream_events(
        id INTEGER PRIMARY KEY,
        history_id INTEGER NOT NULL,
        at INTEGER NOT NULL,
        title TEXT,
        game_name TEXT,
        viewer_count INTEGER
     );
     CREATE INDEX stream_events_history ON stream_events(history_id, at);
     CREATE TABLE activity(
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        kind TEXT NOT NULL,
        login TEXT,
        history_id INTEGER,
        text TEXT NOT NULL
     );
     ALTER TABLE history ADD COLUMN stream_started_at INTEGER;",
    // 2: logins, see auth.rs
    "CREATE TABLE sessions(
        token_hash TEXT PRIMARY KEY,
        role TEXT NOT NULL CHECK(role IN ('admin', 'viewer')),
        expires_at INTEGER NOT NULL
     );",
    // 3: recordings in parts (each start of the capture, and parts filled in from the VOD) and their gaps
    "CREATE TABLE recording_parts(
        history_id INTEGER NOT NULL,
        idx INTEGER NOT NULL,
        dir TEXT NOT NULL,
        started_at INTEGER NOT NULL,
        ended_at INTEGER,
        from_vod INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(history_id, idx)
     );
     CREATE TABLE gaps(
        id INTEGER PRIMARY KEY,
        history_id INTEGER NOT NULL,
        from_at INTEGER NOT NULL,
        to_at INTEGER NOT NULL,
        cause TEXT NOT NULL CHECK(cause IN ('interrupted', 'ad')),
        filled INTEGER NOT NULL DEFAULT 0
     );
     ALTER TABLE history ADD COLUMN user_id TEXT;",
    // 4: background jobs (transcripts, summaries) and searchable transcripts
    "CREATE TABLE jobs(
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL CHECK(kind IN ('transcribe', 'summarize')),
        history_id INTEGER NOT NULL,
        state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued', 'running', 'done', 'failed')),
        progress INTEGER NOT NULL DEFAULT 0, -- transcribe: audio chunks done
        total INTEGER,
        attempts INTEGER NOT NULL DEFAULT 0,
        not_before INTEGER NOT NULL DEFAULT 0, -- retry after a failure, see jobs::retry_delay
        error TEXT,
        cost_usd REAL NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
     );
     CREATE TABLE transcript_segments(
        id INTEGER PRIMARY KEY,
        history_id INTEGER NOT NULL,
        start_ms INTEGER NOT NULL,
        end_ms INTEGER NOT NULL,
        text TEXT NOT NULL
     );
     CREATE INDEX transcript_segments_history ON transcript_segments(history_id, start_ms);
     CREATE VIRTUAL TABLE transcript_fts USING fts5(text, content='transcript_segments', content_rowid='id');
     CREATE TRIGGER transcript_added AFTER INSERT ON transcript_segments BEGIN
        INSERT INTO transcript_fts(rowid, text) VALUES (new.id, new.text);
     END;
     CREATE TRIGGER transcript_removed AFTER DELETE ON transcript_segments BEGIN
        INSERT INTO transcript_fts(transcript_fts, rowid, text) VALUES ('delete', old.id, old.text);
     END;
     ALTER TABLE history ADD COLUMN language TEXT;
     ALTER TABLE history ADD COLUMN summary TEXT;",
    // 5: scrub previews as a job kind (SQLite can't change a CHECK: the table is rebuilt), clips, stars,
    // and where each role stopped watching
    "CREATE TABLE jobs_new(
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL CHECK(kind IN ('transcribe', 'summarize', 'previews')),
        history_id INTEGER NOT NULL,
        state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued', 'running', 'done', 'failed')),
        progress INTEGER NOT NULL DEFAULT 0,
        total INTEGER,
        attempts INTEGER NOT NULL DEFAULT 0,
        not_before INTEGER NOT NULL DEFAULT 0,
        error TEXT,
        cost_usd REAL NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
     );
     INSERT INTO jobs_new SELECT * FROM jobs;
     DROP TABLE jobs;
     ALTER TABLE jobs_new RENAME TO jobs;
     CREATE TABLE clips(
        id INTEGER PRIMARY KEY,
        history_id INTEGER NOT NULL,
        start REAL NOT NULL,
        end REAL NOT NULL,
        file TEXT NOT NULL,
        created_at INTEGER NOT NULL
     );
     CREATE TABLE watch_progress(
        role TEXT NOT NULL,
        history_id INTEGER NOT NULL,
        position REAL NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY(role, history_id)
     );
     ALTER TABLE history ADD COLUMN starred INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE history ADD COLUMN previews INTEGER NOT NULL DEFAULT 0; -- scrub preview sheets made",
    // 6: storage: the trash, cleanup rules, night transcodes, integrity checks and the free-space trend.
    // jobs loses its kind CHECK, so new kinds need no rebuild (unknown ones fail in jobs::run).
    "CREATE TABLE jobs_new(
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL,
        history_id INTEGER NOT NULL,
        state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued', 'running', 'done', 'failed')),
        progress INTEGER NOT NULL DEFAULT 0,
        total INTEGER,
        attempts INTEGER NOT NULL DEFAULT 0,
        not_before INTEGER NOT NULL DEFAULT 0,
        error TEXT,
        cost_usd REAL NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
     );
     INSERT INTO jobs_new SELECT * FROM jobs;
     DROP TABLE jobs;
     ALTER TABLE jobs_new RENAME TO jobs;
     ALTER TABLE history ADD COLUMN deleted_at INTEGER; -- in the trash since
     ALTER TABLE history ADD COLUMN transcoded INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE history ADD COLUMN checked_at INTEGER;
     ALTER TABLE history ADD COLUMN damaged TEXT; -- what the last integrity check found
     CREATE TABLE retention(
        login TEXT PRIMARY KEY,
        keep_days INTEGER,
        keep_last INTEGER,
        max_gb REAL,
        watched_days INTEGER
     );
     CREATE TABLE storage_samples(
        day TEXT PRIMARY KEY,
        at INTEGER NOT NULL,
        free INTEGER NOT NULL
     );",
    // 7: per-channel rules (JSON channels::Rules) and the streams channels announced on their Twitch schedule
    "CREATE TABLE channel_rules(
        login TEXT PRIMARY KEY,
        rules TEXT NOT NULL
     );
     CREATE TABLE announced(
        login TEXT NOT NULL,
        start_at INTEGER NOT NULL,
        end_at INTEGER,
        title TEXT NOT NULL,
        category TEXT
     );
     CREATE INDEX announced_login ON announced(login, start_at);",
    // 8: recording from the stream's start: `gaps` loses its cause CHECK for the new `head` gap (and any
    // later cause); parts know their first and last HLS segment and gaps the ones they miss, which
    // YouTube still serves from its rewind window
    "CREATE TABLE gaps_new(
        id INTEGER PRIMARY KEY,
        history_id INTEGER NOT NULL,
        from_at INTEGER NOT NULL,
        to_at INTEGER NOT NULL,
        cause TEXT NOT NULL,
        filled INTEGER NOT NULL DEFAULT 0,
        from_seq INTEGER,
        to_seq INTEGER
     );
     INSERT INTO gaps_new(id, history_id, from_at, to_at, cause, filled) SELECT id, history_id, from_at, to_at, cause, filled FROM gaps;
     DROP TABLE gaps;
     ALTER TABLE gaps_new RENAME TO gaps;
     ALTER TABLE recording_parts ADD COLUMN first_seq INTEGER;
     ALTER TABLE recording_parts ADD COLUMN last_seq INTEGER;",
    // 9: YouTube recordings whose video was removed since (privated or deleted) are the only copy left
    "ALTER TABLE history ADD COLUMN source_gone_at INTEGER;
     ALTER TABLE history ADD COLUMN source_checked_at INTEGER;",
    // 10: a channel's chat and raids options may be unset, taking its service's default; the old defaults
    // (chat on, raids off) saved with other rules become unset
    "UPDATE channel_rules SET rules = json_remove(rules, '$.chat') WHERE json_extract(rules, '$.chat') = 1;
     UPDATE channel_rules SET rules = json_remove(rules, '$.raids') WHERE json_extract(rules, '$.raids') = 0;",
    // 11: channel pictures set by hand (the files are in CONFIG_DIR/avatars/)
    "CREATE TABLE avatars(login TEXT PRIMARY KEY, updated_at INTEGER NOT NULL);",
    // 12: what a transcode that replaced the file did: the encoder, its quality arguments and the size before
    "ALTER TABLE history ADD COLUMN transcode_encoder TEXT;
     ALTER TABLE history ADD COLUMN transcode_args TEXT;
     ALTER TABLE history ADD COLUMN original_bytes INTEGER;",
    // 13: a channel's simulcast twin becomes a list of twins, at most one per other platform
    "UPDATE channel_rules SET rules = json_set(rules, '$.twins', json_array(json_extract(rules, '$.twin')))
        WHERE json_type(rules, '$.twin') = 'text';
     UPDATE channel_rules SET rules = json_remove(rules, '$.twin');",
    // 14: the saved video's resolution, like 1080p60 (`quality` is what was asked for, e.g. best)
    "ALTER TABLE history ADD COLUMN resolution TEXT;",
    // 15: simulcast twins link both ways: each channel of a group lists all the others (so far only the one
    // that records listed its twins, which had none of their own)
    "INSERT INTO channel_rules(login, rules)
        SELECT t.value, json_object('twins', json((SELECT json_group_array(k) FROM
            (SELECT c.login AS k UNION ALL SELECT o.value FROM json_each(c.rules, '$.twins') o WHERE o.value <> t.value))))
        FROM channel_rules c, json_each(c.rules, '$.twins') t WHERE true
        ON CONFLICT(login) DO UPDATE SET rules = json_set(rules, '$.twins', json(json_extract(excluded.rules, '$.twins')));",
    // 16: a recording its channel's rules paused while its title had a skip word: that word, until it goes on
    "ALTER TABLE history ADD COLUMN paused_for TEXT;",
    // 17: why the stream couldn't be recorded any more when a part's capture ended, and so for the gap after it
    "ALTER TABLE recording_parts ADD COLUMN held TEXT;
     ALTER TABLE gaps ADD COLUMN held TEXT;",
    // 18: free space per disk, by the folder on it (the download path, the archive folder); the samples so far
    // are the download path's
    "CREATE TABLE storage_samples_new(
        disk TEXT NOT NULL,
        day TEXT NOT NULL,
        at INTEGER NOT NULL,
        free INTEGER NOT NULL,
        PRIMARY KEY(disk, day)
     );
     INSERT INTO storage_samples_new(disk, day, at, free)
        SELECT COALESCE((SELECT value FROM settings WHERE key = 'download_path'), ''), day, at, free FROM storage_samples;
     DROP TABLE storage_samples;
     ALTER TABLE storage_samples_new RENAME TO storage_samples;",
    // 19: links that play one recording without a login, for players like mpv (auth::play_link); only their hash
    "CREATE TABLE play_links(
        token_hash TEXT PRIMARY KEY,
        history_id INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
     );",
    // 20: gaps are read per recording (`missing!()` once per /history row)
    "CREATE INDEX gaps_history ON gaps(history_id, from_at);",
    // 21: the VOD a Twitch or Kick recording's stream had when it was saved (Twitch's video id, Kick's video uuid),
    // so a later check can tell that it is gone
    "ALTER TABLE history ADD COLUMN vod_id TEXT;",
    // 22: the entries about videos gone from YouTube get the wording the UI translates
    "UPDATE activity SET text = replace(text, ' is no longer on YouTube; ', ' is no longer available on YouTube; ') WHERE kind = 'source_gone';",
    // 23: when a past stream was downloaded from its VOD: cleanup counts its age from then, not from the stream's day.
    // And recordings are listed by when they started, which isn't their id's order: an index of its own.
    "ALTER TABLE history ADD COLUMN downloaded_at INTEGER;
     CREATE INDEX history_started ON history(started_at, id);",
    // 24: the picture a platform reports for a channel, kept apart from its schedules so it outlives them
    "CREATE TABLE channel_pictures(login TEXT PRIMARY KEY, url TEXT NOT NULL);
     INSERT OR IGNORE INTO channel_pictures(login, url)
        SELECT login, profile_image_url FROM schedules WHERE NULLIF(profile_image_url, '') IS NOT NULL;
     ALTER TABLE schedules DROP COLUMN profile_image_url;",
    // 25: when the preview sheets were made, so their URL changes when they're made again and can be cached for good
    "ALTER TABLE history ADD COLUMN previews_at INTEGER NOT NULL DEFAULT 0;",
    // 26: a clip's own name, empty until given one
    "ALTER TABLE clips ADD COLUMN name TEXT NOT NULL DEFAULT '';",
    // 27: who logged in through single sign-on (`sso:<sub>`) or the proxy's header (`proxy:<name>`), so they keep
    // their own watch progress; a password login stays its role. `users.role` is the role at the last login, for
    // cleanup's "any admin"; a request's authority is always its session's role, never this column.
    "CREATE TABLE users(id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL, first_seen INTEGER NOT NULL);
     ALTER TABLE sessions ADD COLUMN user TEXT;",
    // 28: watch progress belongs to a viewer: a user's id, or the role a password logged in as (what `role` held)
    "ALTER TABLE watch_progress RENAME COLUMN role TO viewer;",
    // 29: stars belong to a viewer like watch progress; lists and cleanup look them up per recording. The shared ones
    // go to the admin, and to the `viewer` key only where a viewer can log in (a viewer password or single sign-on
    // viewer group): viewer-password logins saw them too, and a new single sign-on viewer starts with that key's.
    // Elsewhere nobody could ever take such a star back, and it would keep its recording from cleanup for good.
    "CREATE TABLE stars(viewer TEXT NOT NULL, history_id INTEGER NOT NULL, PRIMARY KEY(viewer, history_id));
     CREATE INDEX stars_history ON stars(history_id);
     INSERT INTO stars SELECT 'admin', id FROM history WHERE starred = 1;
     INSERT INTO stars SELECT 'viewer', id FROM history WHERE starred = 1
       AND EXISTS(SELECT 1 FROM settings WHERE key IN ('viewer_password', 'oidc_viewer_group') AND value != '');
     ALTER TABLE history DROP COLUMN starred;",
    // 30: since when the recording limit holds an open recording back: its next part's gap, or the time after its last
    // part, is then the limit's. And the channel whose raid made a "this stream" schedule: it ranks as that channel.
    "ALTER TABLE history ADD COLUMN limited_at INTEGER;
     ALTER TABLE schedules ADD COLUMN raid_of TEXT;",
    // 31: a viewer's notes on moments of a recording. `t` is wall-clock milliseconds, not video seconds: a gap filled
    // later, or a missed start, moves what the video shows at a given second, never what happened at a given time.
    "CREATE TABLE bookmarks(id INTEGER PRIMARY KEY, viewer TEXT NOT NULL, history_id INTEGER NOT NULL, t INTEGER NOT NULL,
       note TEXT NOT NULL, created_at INTEGER NOT NULL);
     CREATE INDEX bookmarks_history ON bookmarks(history_id, viewer);",
    // 32: links an admin shares (auth::share_link): they end at a fixed time, whatever their use, and may open one clip
    "ALTER TABLE play_links ADD COLUMN shared INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE play_links ADD COLUMN clip_id INTEGER;
     ALTER TABLE play_links ADD COLUMN created_at INTEGER;",
    // 33: another site's address (`web:` keys), the tool that records it, the one that says whether it is live (yt-dlp
    // where it knows the address), its name, and since when (unix seconds) it is live while it is, its stream's id
    // where the tool gives none; of that stream, until the site is offline: whether a part of it ran at real time (so it
    // is no finished video), and whether it is over though the site still says live (sites::judge)
    "CREATE TABLE sites(login TEXT PRIMARY KEY, url TEXT NOT NULL UNIQUE, tool TEXT NOT NULL, judge TEXT NOT NULL, name TEXT NOT NULL,
        live_id TEXT, live_real_time INTEGER NOT NULL DEFAULT 0, live_over INTEGER NOT NULL DEFAULT 0);",
    // 34: what a job needs besides its recording, as JSON: a cut's position, and the file it still has to swap (cut::Arg)
    "ALTER TABLE jobs ADD COLUMN arg TEXT;",
    // 35: the browsers and installed apps that get notifications (push.rs): `viewer` as in `watch_progress`, the role
    // they subscribed with, `events` a JSON array of `push::EVENTS`, `origin` where they reach this server
    "CREATE TABLE push_subscriptions(endpoint TEXT PRIMARY KEY, p256dh TEXT NOT NULL, auth TEXT NOT NULL, viewer TEXT NOT NULL,
        role TEXT NOT NULL, events TEXT NOT NULL, origin TEXT NOT NULL);",
    // 36: the resolution before a transcode replaced the file, beside `original_bytes`. The resolution noted for such a
    // file was the original's, and a rate a little off a usual one is now named after that one (`usual_rate`): both are
    // noted again (`storage::note_resolutions`), the original's stays unknown.
    "ALTER TABLE history ADD COLUMN original_resolution TEXT;
     UPDATE history SET resolution = NULL WHERE (transcoded = 1 AND transcode_encoder IS NOT NULL)
        OR substr(resolution, instr(resolution, 'p') + 1)
            IN ('23', '26', '29', '31', '46', '47', '49', '51', '52', '57', '58', '59', '61', '62', '63');",
    // 37: the recordings joined before a part's segments kept their timestamps, with a short gap in the sound at every
    // segment, so the sound runs ahead of the picture: marked for a repair Settings offered until step 47
    "ALTER TABLE history ADD COLUMN sound_gaps INTEGER NOT NULL DEFAULT 0;
     UPDATE history SET sound_gaps = 1 WHERE status = 'done' AND file LIKE '%.mp4';",
    // 38: what 0.1.9rc8's repair did stretched the sound to the picture's gapped timeline, which chat and chapters don't
    // follow: marked again, so the repair closes the picture's gaps and brings the sound back to it
    "UPDATE history SET sound_gaps = 2 WHERE id IN (SELECT history_id FROM jobs WHERE kind = 'fix_sound' AND state = 'done');",
    // 39: devices linked with a code (auth::device_code): a session with the device's name, since when and when it was last
    // used; and the codes waiting for someone to confirm them (`role` once they did)
    "ALTER TABLE sessions ADD COLUMN device TEXT;
     ALTER TABLE sessions ADD COLUMN created_at INTEGER;
     ALTER TABLE sessions ADD COLUMN last_used INTEGER;
     CREATE TABLE device_codes(device_hash TEXT PRIMARY KEY, user_code TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
        expires_at INTEGER NOT NULL, role TEXT, user TEXT, denied INTEGER NOT NULL DEFAULT 0, polled_at INTEGER NOT NULL DEFAULT 0);",
    // 40: what cloud requests cost, by the month (local time, "2026-12") they were made in, for the budget
    // (`jobs::spent_this_month`): the jobs that note their cost too go with their recording or from the list. What the
    // jobs still there cost is carried over, under the month each was last worked on, as it counted until now.
    "CREATE TABLE spending(month TEXT PRIMARY KEY, usd REAL NOT NULL);
     INSERT INTO spending SELECT strftime('%Y-%m', updated_at, 'unixepoch', 'localtime'), SUM(cost_usd) FROM jobs
        WHERE cost_usd > 0 GROUP BY 1;",
    // 41: when a recording's thumbnail was last thrown away to be made again (0: never), so its URL changes with it
    // and no browser or media player shows the old one from its cache
    "ALTER TABLE history ADD COLUMN thumbnail_at INTEGER NOT NULL DEFAULT 0;",
    // 42: who asked for a device's code (`auth::client`), so one address can't take all the codes that may wait
    "ALTER TABLE device_codes ADD COLUMN address TEXT NOT NULL DEFAULT '';",
    // 43: how a viewer (as in `watch_progress`) arranged the Now page: its sections' order and the hidden ones, as JSON
    "CREATE TABLE now_layouts(viewer TEXT PRIMARY KEY, layout TEXT NOT NULL);",
    // 44: the page an extension last named for a channel, where the manifest's one pattern doesn't fit them all
    "CREATE TABLE channel_pages(login TEXT PRIMARY KEY, url TEXT NOT NULL);",
    // 45: finished jobs stay, a few for each recording, and Settings asks for each recording whether it has one
    "CREATE INDEX jobs_history ON jobs(history_id);",
    // 46: share links in tables of their own (api/shares.rs), as one may open several recordings: with their token, so that
    // they can be copied again (NULL for those made before, whose token nobody kept), and an end or none. `boxes` is what they
    // show beside the video, comma-separated; the ones made before showed its subtitles. A link goes with its last item.
    "CREATE TABLE shares(id INTEGER PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE, token TEXT, note TEXT NOT NULL DEFAULT '',
        password TEXT, download INTEGER NOT NULL DEFAULT 0, boxes TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER,
        opens INTEGER NOT NULL DEFAULT 0, opened_at INTEGER);
     CREATE TABLE share_items(id INTEGER PRIMARY KEY, share_id INTEGER NOT NULL, position INTEGER NOT NULL, history_id INTEGER NOT NULL,
        clip_id INTEGER);
     CREATE INDEX share_items_share ON share_items(share_id);
     CREATE INDEX share_items_history ON share_items(history_id);
     INSERT INTO shares(id, token_hash, boxes, created_at, expires_at)
        SELECT rowid, token_hash, 'subtitles', COALESCE(created_at, 0), expires_at FROM play_links WHERE shared;
     INSERT INTO share_items(share_id, position, history_id, clip_id) SELECT rowid, 0, history_id, clip_id FROM play_links WHERE shared;
     CREATE TRIGGER share_emptied AFTER DELETE ON share_items WHEN NOT EXISTS(SELECT 1 FROM share_items WHERE share_id = OLD.share_id)
        BEGIN DELETE FROM shares WHERE id = OLD.share_id; END;
     DELETE FROM play_links WHERE shared;
     ALTER TABLE play_links DROP COLUMN shared;
     ALTER TABLE play_links DROP COLUMN clip_id;",
    // 47: the sound repair of steps 37 and 38 is gone: only versions before the first public one made such recordings
    "ALTER TABLE history DROP COLUMN sound_gaps;
     DELETE FROM jobs WHERE kind = 'fix_sound';",
    // 48: what a person (`auth::person`) picked under Settings › Appearance, as JSON. Nothing of it is kept for the viewer
    // password, which several people share: its layout of the Now page goes.
    "CREATE TABLE appearances(viewer TEXT PRIMARY KEY, settings TEXT NOT NULL);
     DELETE FROM now_layouts WHERE viewer = 'viewer';",
    // 49: the extension catalog there is from the start moved (`PRESET` in services/extension/store.rs). Its old address becomes
    // the new one, once, in the list, in what is remembered of its key and was warned of, and in the trust of automatic updates.
    // Where both are there, what was kept for the old one counts: that was checked with the built-in key.
    "UPDATE settings SET value = (SELECT json_group_array(address ORDER BY place) FROM (
         SELECT iif(value COLLATE NOCASE IN ('https://github.com/Mindus1/tapedeck-extensions', 'https://github.com/ferrichrome/tapedeck-extensions'),
             'https://github.com/ferrichrome/tapedeck-extensions', value) AS address, min(key) AS place FROM json_each(settings.value) GROUP BY address))
       WHERE key = 'extension_catalogs' AND iif(json_valid(value), json_type(value), '') = 'array';
     UPDATE settings SET value = (SELECT json_group_object(slot, value) FROM (
         SELECT iif(address COLLATE NOCASE IN ('https://github.com/Mindus1/tapedeck-extensions', 'https://github.com/ferrichrome/tapedeck-extensions'),
             'https://github.com/ferrichrome/tapedeck-extensions' || named, address || named) AS slot, value,
             min(address <> 'https://github.com/Mindus1/tapedeck-extensions') FROM (
             SELECT value, substr(key, 1, instr(key || '#', '#') - 1) AS address, substr(key, instr(key || '#', '#')) AS named
             FROM json_each(settings.value)) GROUP BY slot))
       WHERE key IN ('extension_keys', 'extension_keys_warned') AND iif(json_valid(value), json_type(value), '') = 'object';
     UPDATE settings SET value = 'https://github.com/ferrichrome/tapedeck-extensions' WHERE substr(key, 1, 15) = 'extension_auto_'
         AND value COLLATE NOCASE IN ('https://github.com/Mindus1/tapedeck-extensions', 'https://github.com/ferrichrome/tapedeck-extensions');",
];

/// What may keep the recording 1, as SQL, and whether it does: for the two places that go by it, cleanup and the minimum length.
#[cfg(test)]
pub(crate) const KEEPING: [(&str, &str, bool); 10] = [
    ("nothing", "", false),
    ("a star", "INSERT INTO stars(viewer, history_id) VALUES ('sso:vic', 1);", true),
    (
        "a link",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, unixepoch() + 60, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, NULL);",
        true,
    ),
    (
        "a link to a clip of it",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, unixepoch() + 60, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, 7);",
        true,
    ),
    (
        "a link without an end",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, NULL, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, NULL);",
        true,
    ),
    (
        "a link that has expired",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, unixepoch() - 60, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, NULL);",
        false,
    ),
    (
        "a link that was revoked",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, NULL, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, NULL); DELETE FROM share_items WHERE share_id = 1;",
        false,
    ),
    (
        "two links, one of them expired",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, unixepoch() - 60, 0, NULL),
            (2, 'b', 'b', '', NULL, 0, '', 0, unixepoch() + 60, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 1, NULL), (2, 2, 0, 1, NULL);",
        true,
    ),
    (
        "a link to another recording",
        "INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, NULL, 0, NULL);
        INSERT INTO share_items VALUES (1, 1, 0, 2, NULL);",
        false,
    ),
    ("a player's link", "INSERT INTO play_links(token_hash, history_id, expires_at) VALUES ('p', 1, unixepoch() + 60);", false),
];

#[cfg(test)]
pub fn test_db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    migrate(&db).unwrap();
    db
}

/// Whether a later version of Tapedeck used this database already: it may have changed what this one relies on.
pub fn is_newer(db: &Connection) -> rusqlite::Result<bool> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(version as usize > STEPS.len())
}

/// What `copy_before_update` makes, beside the database.
pub const BEFORE_UPDATE: &str = "tapedeck-before-update.db";

/// Copies a database that this version is about to change into `folder`, in the place of the copy from the update before: an
/// older version doesn't open a changed one, so this is the way back to it.
pub fn copy_before_update(db: &Connection, folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 || version as usize >= STEPS.len() {
        return Ok(());
    }
    info!("copying the database to {BEFORE_UPDATE} before this version changes it; a large one takes a while");
    let new = folder.join("tapedeck-before-update.new");
    // there before it has anything in it, as it holds the same secrets
    std::fs::write(&new, "")?;
    crate::only_ours(&new);
    db.execute("VACUUM INTO ?1", [new.to_string_lossy()])?;
    std::fs::rename(new, folder.join(BEFORE_UPDATE))?;
    Ok(())
}

/// Brings any database up to the latest version: the schema from before versioning first (version 0,
/// safe to run again), then each step not applied yet.
pub fn migrate(db: &Connection) -> rusqlite::Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        unversioned(db)?;
    }
    let Some(steps) = STEPS.get(version as usize..).filter(|steps| !steps.is_empty()) else { return Ok(()) };
    // all of them or none: one that failed after the first would leave a database no older version opens, and the next start
    // would copy that one over the copy from before
    let all = db.unchecked_transaction()?;
    for step in steps {
        all.execute_batch(step)?;
    }
    all.pragma_update(None, "user_version", STEPS.len() as i64)?;
    all.commit()
}

/// The schema before versioning. Older DBs had one `channels(login, quality, mode, last_stream_id,
/// skip_stream_id)` row per login; they move to `schedules`. Old "always" skips were never
/// cleared and would now mean paused, so they are dropped.
fn unversioned(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(SCHEMA)?;
    db.execute_batch(SCHEDULES)?;
    let has_old: bool = db.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'channels'", [], |r| r.get(0))?;
    if has_old {
        db.execute_batch(
            "BEGIN;
             INSERT OR IGNORE INTO schedules(login, kind, quality, last_stream_id, skip_stream_id)
                SELECT login, CASE mode WHEN 'always' THEN 'always' ELSE 'next' END, quality, last_stream_id,
                       CASE mode WHEN 'always' THEN NULL ELSE skip_stream_id END FROM channels;
             DROP TABLE channels;
             COMMIT;",
        )?;
    }
    // qualities used to include the framerate ("1080p60")
    db.execute("UPDATE schedules SET quality = replace(quality, 'p60', 'p') WHERE quality LIKE '%p60'", [])?;
    // columns added after the first release
    for (table, column) in [("schedules", "display_name"), ("history", "display_name"), ("schedules", "profile_image_url")] {
        let has: bool =
            db.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'"), [], |r| r.get(0))?;
        if !has {
            db.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"), [])?;
        }
    }
    // 'planned' came later; SQLite can't change a CHECK constraint, so the table is rebuilt once
    let sql: String = db.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'schedules'", [], |r| r.get(0))?;
    if !sql.contains("'planned'") {
        let create = SCHEDULES.replace("IF NOT EXISTS schedules(", "schedules_new(");
        db.execute_batch(&format!(
            "BEGIN;
             {create};
             INSERT INTO schedules_new(login, kind, quality, last_stream_id, skip_stream_id, offline_since, display_name,
                                       profile_image_url)
                SELECT login, kind, quality, last_stream_id, skip_stream_id, offline_since, display_name, profile_image_url
                FROM schedules;
             DROP TABLE schedules;
             ALTER TABLE schedules_new RENAME TO schedules;
             COMMIT;"
        ))?;
    }
    Ok(())
}

/// A `schedules` row; `recorder::decide` explains `last` and `skip`.
pub struct Schedule {
    pub login: String,
    pub kind: String,
    pub quality: String,
    pub last: Option<String>,
    pub skip: Option<String>,
    pub offline_since: Option<i64>,
    pub display_name: String,
    pub plan: Option<Plan>,
    /// The channel whose raid made this "this stream" schedule.
    pub raid_of: Option<String>,
}

impl Schedule {
    /// "current" and "next" record one stream; "always" and "planned" every stream (planned only on its days).
    pub fn once(&self) -> bool {
        matches!(self.kind.as_str(), "current" | "next")
    }

    /// An "all streams"/"planned" schedule the user stopped; it resumes after the channel was offline a while.
    pub fn paused(&self) -> bool {
        !self.once() && self.skip.is_some()
    }

    /// Whether this and `other` are the same schedule, for the same stream.
    pub fn same_streams(&self, other: &Schedule) -> bool {
        (&self.login, &self.kind, &self.last, &self.skip) == (&other.login, &other.kind, &other.last, &other.skip)
    }

    pub fn wants(&self, stream_id: &str) -> bool {
        recorder::wants(self.once(), self.last.as_deref(), self.skip.as_deref(), stream_id)
    }
}

/// All schedules, or those of one login; each channel's in the order current, next, always.
pub fn schedules(db: &Connection, login: Option<&str>) -> rusqlite::Result<Vec<Schedule>> {
    db.prepare(
        "SELECT login, kind, quality, last_stream_id, skip_stream_id, offline_since, COALESCE(display_name, login), plan, raid_of
         FROM schedules WHERE ?1 IS NULL OR login = ?1
         ORDER BY login, CASE kind WHEN 'current' THEN 0 WHEN 'next' THEN 1 ELSE 2 END",
    )?
    .query_map([login], |r| {
        Ok(Schedule {
            login: r.get(0)?,
            kind: r.get(1)?,
            quality: r.get(2)?,
            last: r.get(3)?,
            skip: r.get(4)?,
            offline_since: r.get(5)?,
            display_name: r.get(6)?,
            plan: r.get::<_, Option<String>>(7)?.and_then(|p| serde_json::from_str(&p).ok()),
            raid_of: r.get(8)?,
        })
    })?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::{migrate, schedules};
    use crate::rows;
    use rusqlite::Connection;

    #[test]
    fn copies_a_database_before_a_new_version_changes_it() {
        let dir = crate::test_dir("before-update");
        let copy = dir.join(super::BEFORE_UPDATE);
        let db = Connection::open(dir.join("tapedeck.db")).unwrap();
        let version = |db: &Connection| -> usize { db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap() as usize };
        let kept = || -> String { Connection::open(&copy).unwrap().query_row("SELECT value FROM settings", [], |r| r.get(0)).unwrap() };
        // a new one, and one this version made
        super::copy_before_update(&db, &dir).unwrap();
        migrate(&db).unwrap();
        super::copy_before_update(&db, &dir).unwrap();
        assert!(!copy.exists());
        let before = super::STEPS.len() - 1;
        for value in ["first", "second"] {
            db.execute("INSERT OR REPLACE INTO settings(key, value) VALUES ('client_id', ?1)", [value]).unwrap();
            db.pragma_update(None, "user_version", before as i64).unwrap();
            super::copy_before_update(&db, &dir).unwrap();
            assert_eq!((kept().as_str(), version(&Connection::open(&copy).unwrap())), (value, before));
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing else is left there");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn an_update_that_fails_halfway_leaves_the_database_as_it_was() {
        // step 44 goes through, 45 finds what it makes there already
        let db = at_version(43);
        db.execute_batch("CREATE INDEX jobs_history ON jobs(history_id)").unwrap();
        assert!(migrate(&db).is_err());
        let left =
            "SELECT (SELECT user_version FROM pragma_user_version) || EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'channel_pages')";
        assert_eq!(db.query_row(left, [], |r| r.get::<_, String>(0)).unwrap(), "430");
        db.execute_batch("DROP INDEX jobs_history").unwrap();
        migrate(&db).unwrap();
        assert_eq!(db.query_row(left, [], |r| r.get::<_, String>(0)).unwrap(), format!("{}1", super::STEPS.len()));
    }

    #[test]
    fn loads_schedules_per_channel_in_kind_order() {
        let db = super::test_db();
        db.execute_batch(
            "INSERT INTO schedules(login, kind, quality, skip_stream_id) VALUES
                ('b', 'always', 'best', 's1'), ('b', 'current', '720p', NULL), ('a', 'next', 'best', NULL);",
        )
        .unwrap();
        let all = schedules(&db, None).unwrap();
        let keys: Vec<_> = all.iter().map(|s| (s.login.as_str(), s.kind.as_str())).collect();
        assert_eq!(keys, [("a", "next"), ("b", "current"), ("b", "always")]);
        assert_eq!(all[0].display_name, "a"); // no display name stored: the login
        assert!(all[2].paused() && !all[1].paused());
        assert_eq!(schedules(&db, Some("b")).unwrap().len(), 2);
    }

    /// A database as a version with this many of the `STEPS` left it.
    fn at_version(steps: usize) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        super::unversioned(&db).unwrap();
        super::STEPS[..steps].iter().for_each(|step| db.execute_batch(step).unwrap());
        db.execute_batch(&format!("PRAGMA user_version = {steps}")).unwrap();
        db
    }

    #[test]
    fn share_links_made_before_they_had_their_own_tables_go_on() {
        let db = at_version(45);
        db.execute_batch(
            "INSERT INTO play_links(token_hash, history_id, expires_at, shared, clip_id, created_at) VALUES
                ('player', 1, 9, 0, NULL, 3), ('whole', 1, 10, 1, NULL, 4), ('clip', 2, 11, 1, 7, 5);",
        )
        .unwrap();
        migrate(&db).unwrap();
        let links = "SELECT token_hash || ' ' || history_id || ' ' || COALESCE(clip_id, '-') || ' ' || created_at || '-' || expires_at || ' ' || boxes
                     FROM shares s JOIN share_items i ON i.share_id = s.id WHERE token IS NULL AND NOT download AND password IS NULL ORDER BY s.id";
        let rows = rows::<String>;
        assert_eq!(rows(&db, links), ["whole 1 - 4-10 subtitles", "clip 2 7 5-11 subtitles"]);
        assert_eq!(rows(&db, "SELECT token_hash FROM play_links"), ["player"]);
        // a link goes with its last recording
        db.execute("DELETE FROM share_items WHERE history_id = 1", []).unwrap();
        assert_eq!(rows(&db, "SELECT token_hash FROM shares"), ["clip"]);
    }

    #[test]
    fn the_viewer_passwords_layout_of_the_now_page_goes() {
        let db = at_version(47);
        db.execute_batch("INSERT INTO now_layouts(viewer, layout) VALUES ('viewer', '{}'), ('admin', '{}'), ('sso:vic', '{}')").unwrap();
        migrate(&db).unwrap();
        assert_eq!(rows::<String>(&db, "SELECT viewer FROM now_layouts ORDER BY viewer"), ["admin", "sso:vic"]);
    }

    #[test]
    fn moves_the_preset_catalog_and_leaves_what_it_cant_read() {
        let (old, new) = ("https://github.com/Mindus1/tapedeck-extensions", "https://github.com/ferrichrome/tapedeck-extensions");
        let list = |addresses: &[&str]| serde_json::to_string(addresses).unwrap();
        let (fork, branch) = (format!("{old}-2"), format!("{old}/tree/dev"));
        for (key, before, after) in [
            ("extension_catalogs", list(&["https://a.test/x", &old.to_lowercase(), old, new]), list(&["https://a.test/x", new])),
            ("extension_catalogs", list(&[&fork, &branch]), list(&[&fork, &branch])),
            ("extension_catalogs", "[]".into(), "[]".into()),
            ("extension_catalogs", "[\"".into(), "[\"".into()),
            ("extension_catalogs", "{}".into(), "{}".into()),
            ("extension_keys", format!(r#"{{"{old}#key=a":"","{new}#key=a":"b"}}"#), format!(r#"{{"{new}#key=a":""}}"#)),
            ("extension_keys", "nonsense".into(), "nonsense".into()),
            ("extension_keys_warned", format!(r#"{{"{old}":"b"}}"#), format!(r#"{{"{new}":"b"}}"#)),
            ("extension_auto_rumble", old.into(), new.into()),
            ("extension_auto_rumble", "".into(), "".into()),
            ("client_id", old.into(), old.into()),
        ] {
            let db = at_version(48);
            db.execute("INSERT OR REPLACE INTO settings(key, value) VALUES (?1, ?2)", [key, &before]).unwrap();
            migrate(&db).unwrap();
            let value: String = db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).unwrap();
            assert_eq!(value, after, "{key}: {before}");
        }
    }

    #[test]
    fn migrates_released_channels_table() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE channels(login TEXT PRIMARY KEY, quality TEXT NOT NULL,
                mode TEXT NOT NULL CHECK(mode IN ('once','always')), last_stream_id TEXT, skip_stream_id TEXT);
             INSERT INTO channels VALUES ('a', 'best', 'once', NULL, 's0'), ('b', '720p', 'always', 's1', 's1');",
        )
        .unwrap();
        migrate(&db).unwrap();
        let found =
            rows::<String>(&db, "SELECT login || ' ' || kind || ' ' || COALESCE(skip_stream_id, '-') FROM schedules ORDER BY login");
        assert_eq!(found, ["a next s0", "b always -"]);
        migrate(&db).unwrap(); // idempotent on the next start
    }

    #[test]
    fn upgrades_unversioned_database_once() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(super::SCHEMA).unwrap();
        db.execute("INSERT INTO history(login, started_at, status) VALUES ('a', 1, 'done')", []).unwrap();
        migrate(&db).unwrap();
        migrate(&db).unwrap(); // the next start finds nothing to do
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version as usize, super::STEPS.len());
        assert!(!super::is_newer(&db).unwrap());
        db.execute("INSERT INTO stream_events(history_id, at, title) VALUES (1, 2, 't')", []).unwrap();
        let started: Option<i64> = db.query_row("SELECT stream_started_at FROM history", [], |r| r.get(0)).unwrap();
        assert_eq!(started, None);
    }

    #[test]
    fn a_later_versions_database_is_recognized() {
        let db = super::test_db();
        db.execute_batch(&format!("PRAGMA user_version = {}", super::STEPS.len() + 1)).unwrap();
        assert!(super::is_newer(&db).unwrap());
    }

    #[test]
    fn moves_channel_pictures_out_of_schedules() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(super::SCHEMA).unwrap();
        db.execute_batch(super::SCHEDULES).unwrap();
        db.execute_batch(
            "INSERT INTO schedules(login, kind, quality, profile_image_url) VALUES
                ('vexa', 'always', 'best', 'https://img/a.png'), ('vexa', 'next', 'best', 'https://img/b.png'),
                ('kick:x', 'always', 'best', '');",
        )
        .unwrap();
        migrate(&db).unwrap();
        let pictures = rows::<String>(&db, "SELECT login || ' ' || url FROM channel_pictures");
        assert!(pictures.len() == 1 && pictures[0].starts_with("vexa https://img/"), "{pictures:?}");
        assert!(db.prepare("SELECT profile_image_url FROM schedules").is_err());
    }

    #[test]
    fn rewrites_what_earlier_versions_stored() {
        let rules = "SELECT login || ' ' || rules FROM channel_rules ORDER BY login";
        let cases: [(&str, usize, &str, &str, &[&str]); 3] = [
            (
                "a twin moves into a list",
                12,
                r#"INSERT INTO channel_rules(login, rules) VALUES ('a', '{"twin":"yt:UCx","chat":false}'), ('b', '{"twin":null}'), ('c', '{}');"#,
                rules,
                &[r#"a {"chat":false,"twins":["yt:UCx"]}"#, "b {}", "c {}"],
            ),
            (
                "twins are linked both ways",
                14,
                r#"INSERT INTO channel_rules(login, rules) VALUES ('a', '{"twins":["yt:UCx","kick:a"]}'), ('yt:UCx', '{"chat":false}');"#,
                rules,
                &[
                    r#"a {"twins":["yt:UCx","kick:a"]}"#,
                    r#"kick:a {"twins":["a","yt:UCx"]}"#,
                    r#"yt:UCx {"chat":false,"twins":["a","kick:a"]}"#,
                ],
            ),
            (
                "a video gone from YouTube is worded anew, the same words in a raid's title are not",
                21,
                r#"INSERT INTO activity(at, kind, login, text) VALUES
                    (1, 'source_gone', 'yt:a', 'Lo: "Fi" is no longer on YouTube; this recording is the only copy'),
                    (2, 'raid', 'b', 'A raided B: "It is no longer on YouTube; sad" goes on');"#,
                "SELECT text FROM activity ORDER BY at",
                &[
                    r#"Lo: "Fi" is no longer available on YouTube; this recording is the only copy"#,
                    r#"A raided B: "It is no longer on YouTube; sad" goes on"#,
                ],
            ),
        ];
        for (what, step, before, query, after) in cases {
            let db = super::test_db();
            db.execute_batch(before).unwrap();
            db.execute_batch(super::STEPS[step]).unwrap();
            assert_eq!(rows::<String>(&db, query), after, "{what}");
        }
    }

    #[test]
    fn moves_stars_to_the_roles_that_can_log_in() {
        let stars_after = |settings: &str| {
            let db = at_version(28);
            db.execute_batch(&format!(
                "INSERT INTO history(id, login, started_at, status, starred) VALUES (1, 'a', 1, 'done', 1), (2, 'a', 2, 'done', 0);
                 {settings}"
            ))
            .unwrap();
            migrate(&db).unwrap();
            assert!(db.prepare("SELECT starred FROM history").is_err());
            rows::<String>(&db, "SELECT viewer || ':' || history_id FROM stars ORDER BY viewer")
        };
        // nobody can log in as a viewer: a `viewer` star could never be taken back
        assert_eq!(stars_after("INSERT INTO settings(key, value) VALUES ('viewer_password', '')"), ["admin:1"]);
        assert_eq!(stars_after("INSERT INTO settings(key, value) VALUES ('viewer_password', 'hash')"), ["admin:1", "viewer:1"]);
        assert_eq!(stars_after("INSERT INTO settings(key, value) VALUES ('oidc_viewer_group', 'viewers')"), ["admin:1", "viewer:1"]);
    }

    #[test]
    fn forgets_the_sound_repair_and_its_jobs() {
        let db = at_version(46);
        db.execute_batch(
            "INSERT INTO history(id, login, started_at, status, file, sound_gaps) VALUES (1, 'a', 0, 'done', 'a.mp4', 1);
             INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES
                ('fix_sound', 1, 'queued', 0, 0), ('fix_sound', 1, 'failed', 0, 0), ('fix_sound', 1, 'done', 0, 0), ('verify', 1, 'done', 0, 0);",
        )
        .unwrap();
        migrate(&db).unwrap();
        assert_eq!(rows::<String>(&db, "SELECT kind FROM jobs"), ["verify"]);
        assert_eq!(rows::<String>(&db, "SELECT file FROM history"), ["a.mp4"]);
        assert!(db.prepare("SELECT sound_gaps FROM history").is_err());
    }

    #[test]
    fn carries_what_the_jobs_cost_over_to_the_months_spending() {
        let db = at_version(39);
        // two paid for this month, one that cost nothing, one from an earlier month
        db.execute(
            "INSERT INTO jobs(kind, history_id, state, cost_usd, created_at, updated_at) VALUES
                ('transcribe', 1, 'done', 0.5, 0, ?1), ('summarize', 1, 'failed', 0.25, 0, ?1), ('previews', 1, 'done', 0, 0, ?1),
                ('summarize', 2, 'done', 9, 0, 0)",
            [crate::now()],
        )
        .unwrap();
        migrate(&db).unwrap();
        assert_eq!(crate::jobs::spent_this_month(&db).unwrap(), 0.75);
        let months: i64 = db.query_row("SELECT COUNT(*) FROM spending", [], |r| r.get(0)).unwrap();
        assert_eq!(months, 2);
    }

    #[test]
    fn notes_again_the_resolutions_of_transcoded_files_and_of_rates_now_named_otherwise() {
        let db = at_version(35);
        db.execute_batch(
            "INSERT INTO history(id, login, started_at, status, resolution, transcoded, transcode_encoder) VALUES
                (1, 'a', 0, 'done', '1080p60', 1, 'libx265'), (2, 'a', 0, 'done', '1080p60', 1, NULL), (3, 'a', 0, 'done', '1440p', 0, NULL);",
        )
        .unwrap();
        for rate in 1..=240 {
            db.execute("INSERT INTO history(login, started_at, status, resolution) VALUES ('a', 0, 'done', ?1)", [format!("1080p{rate}")])
                .unwrap();
        }
        migrate(&db).unwrap();
        let ids = |sql: &str| rows::<i64>(&db, sql);
        assert_eq!(ids("SELECT id FROM history WHERE id <= 3 AND resolution IS NULL"), [1]);
        // exactly the rates whose name differs now
        let renamed: Vec<i64> =
            (1..=240).filter(|rate| crate::transcode::resolution_name(&format!("1080,{rate}")) != Some(format!("1080p{rate}"))).collect();
        assert_eq!(ids("SELECT id - 3 FROM history WHERE id > 3 AND resolution IS NULL ORDER BY id"), renamed);
        assert!(ids("SELECT id FROM history WHERE original_resolution IS NOT NULL").is_empty());
    }

    #[test]
    fn rebuilds_schedules_to_allow_planned() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE schedules(login TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('current','next','always')),
                quality TEXT NOT NULL, last_stream_id TEXT, skip_stream_id TEXT, offline_since INTEGER,
                display_name TEXT, profile_image_url TEXT, PRIMARY KEY(login, kind));
             INSERT INTO schedules(login, kind, quality) VALUES ('a', 'always', 'best');",
        )
        .unwrap();
        migrate(&db).unwrap();
        db.execute("INSERT INTO schedules(login, kind, quality, plan) VALUES ('a', 'planned', 'best', '{}')", []).unwrap();
        assert_eq!(schedules(&db, Some("a")).unwrap().len(), 2);
    }
}
