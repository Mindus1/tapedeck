//! The Library in numbers (`GET /api/stats`): what is saved, by channel, category and time, how much of it was watched
//! and how much of each stream was caught. It counts the recordings that are saved and not in the trash, by when they
//! were recorded.

use super::*;
use crate::now;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct StatsQuery {
    /// Only recordings that started in the last so many days; 0: all of them.
    #[serde(default)]
    days: i64,
    /// Only these services' recordings, as for `/history`.
    services: Option<String>,
}

/// A saved recording, as far as the numbers need it.
struct Saved {
    id: i64,
    login: String,
    name: String,
    started_at: i64,
    ended_at: i64,
    sum: Sum,
    /// What a transcode made its file smaller by; `None` for one that wasn't replaced by a transcode.
    shrunk: Option<i64>,
    file: Option<String>,
}

/// Recordings added up: how many, their videos' length, their size, and how many of them the asking role has watched.
#[derive(Serialize, Default, Clone, Copy, Debug, PartialEq)]
struct Sum {
    recordings: i64,
    seconds: i64,
    bytes: i64,
    watched: i64,
}

impl std::ops::AddAssign for Sum {
    fn add_assign(&mut self, other: Sum) {
        self.recordings += other.recordings;
        self.seconds += other.seconds;
        self.bytes += other.bytes;
        self.watched += other.watched;
    }
}

/// A day (`2026-11-08`) or a month (`2026-11`) and what was recorded in it.
#[derive(Serialize, Debug, PartialEq)]
struct Period {
    key: String,
    #[serde(flatten)]
    sum: Sum,
}

#[derive(Serialize)]
struct ChannelSum {
    login: String,
    display_name: String,
    profile_image_url: Option<String>,
    #[serde(flatten)]
    sum: Sum,
}

#[derive(Serialize)]
pub(super) struct Stats {
    #[serde(flatten)]
    total: Sum,
    /// Stream time the videos lack and should have, in seconds: what a capture lost, an ad break covered or a late
    /// start missed, and wasn't filled in. Time the stream was offline, paused by the rules or not public was never
    /// there to record and counts as neither.
    missing: i64,
    /// `missing` by the gaps' cause (`interrupted`, `ad`, `head`, `limit`).
    causes: BTreeMap<String, i64>,
    /// What of such gaps was filled in afterwards, in seconds.
    filled: i64,
    /// What `periods` are: `day` or `month`.
    by: &'static str,
    periods: Vec<Period>,
    /// The most recorded first.
    channels: Vec<ChannelSum>,
    /// The ten categories with the most recorded time, as `[name, seconds]`.
    categories: Vec<(String, i64)>,
    /// The seconds recordings ran in each hour of the week, local time: 168 of them, Monday 0:00 first. From start to
    /// end, their gaps included, as `categories` are.
    hours: Vec<i64>,
    /// Recordings a transcode replaced, and how many bytes that saved.
    transcoded: i64,
    saved_bytes: i64,
    /// What is in the archive folder; left out while none is set.
    archived: Option<Sum>,
}

/// Adds the time from `from` to `to` to the hours of the week it falls in, in `tz`.
fn spread(hours: &mut [i64], from: i64, to: i64, tz: &TimeZone) {
    let mut at = from;
    while at < to {
        let Ok(local) = Timestamp::from_second(at).map(|t| t.to_zoned_datetime(tz.clone())) else { return };
        let next = (at + 3600 - i64::from(local.minute()) * 60 - i64::from(local.second())).min(to);
        hours[local.weekday().to_monday_zero_offset() as usize * 24 + local.hour() as usize] += next - at;
        at = next;
    }
}

/// A span of up to this many days is summed by day, a longer one by month.
const BY_DAY: i64 = 92;

/// The recordings by the day or month they started in, in `tz`: every one from the first to today, the empty ones too,
/// so a chart of them has no holes. With `days` the first is the day that long ago, otherwise the oldest recording's.
fn periods(saved: &[Saved], days: i64, now: i64, tz: &TimeZone) -> (&'static str, Vec<Period>) {
    let date = |at: i64| Timestamp::from_second(at).unwrap_or_default().to_zoned_datetime(tz.clone()).date();
    let by_day = (1..=BY_DAY).contains(&days);
    let key = |day: Date| day.strftime(if by_day { "%Y-%m-%d" } else { "%Y-%m" }).to_string();
    let today = date(now);
    let first = if days > 0 { date(now - days * 86400) } else { saved.iter().map(|r| date(r.started_at)).min().unwrap_or(today) };
    let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
    let mut day = first;
    while day <= today {
        sums.entry(key(day)).or_default();
        let Ok(next) = day.tomorrow() else { break };
        day = next;
    }
    for r in saved {
        // one from before the first day (a clock set back) has no bar, and none is made for it
        if let Some(sum) = sums.get_mut(&key(date(r.started_at))) {
            *sum += r.sum;
        }
    }
    (if by_day { "day" } else { "month" }, sums.into_iter().map(|(key, sum)| Period { key, sum }).collect())
}

pub(super) async fn stats(State(s): State<St>, Query(q): Query<StatsQuery>, headers: axum::http::HeaderMap) -> ApiResult<Stats> {
    let viewer = auth::viewer(&s, &headers);
    // off the async threads: the first look at a large Library reads every recording's categories
    Ok(Json(tokio::task::spawn_blocking(move || summarize(&s, &q, &viewer)).await??))
}

fn summarize(s: &St, q: &StatsQuery, viewer: &str) -> rusqlite::Result<Stats> {
    let folders = storage::Folders::read(s);
    let now = now();
    // a span is ten years at most: a request can't ask for a period per day since the year dot
    let days = q.days.clamp(0, 3660);
    let since = if days > 0 { now - days * 86400 } else { 0 };
    // names that aren't a service are left out, so a list of only those shows nothing
    let services = q.services.as_deref().map_or("1".into(), |names| {
        of_services(&names.split(',').filter_map(|name| super::schedules::service(name).ok()).collect::<Vec<_>>())
    });
    let counted = format!("status = 'done' AND deleted_at IS NULL AND started_at >= ?1 AND {services}");
    let db = s.db.lock().unwrap();

    let saved: Vec<Saved> = db
        .prepare(&format!(
            "SELECT id, login, COALESCE(display_name, login), started_at, COALESCE(ended_at, started_at), MAX(0, {video}), COALESCE(bytes, 0),
                    EXISTS(SELECT 1 FROM watch_progress w WHERE w.history_id = history.id AND w.viewer = ?2 AND {watched}),
                    MAX(0, original_bytes - bytes), file
             FROM history WHERE {counted} ORDER BY started_at DESC",
            video = video_secs!(),
            watched = watched!(),
        ))?
        .query_map(params![since, viewer], |r| {
            Ok(Saved {
                id: r.get(0)?,
                login: r.get(1)?,
                name: r.get(2)?,
                started_at: r.get(3)?,
                ended_at: r.get(4)?,
                sum: Sum { recordings: 1, seconds: r.get(5)?, bytes: r.get(6)?, watched: r.get(7)? },
                shrunk: r.get(8)?,
                file: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut total = Sum::default();
    // by channel, each under the name its newest recording has
    let mut by_channel: BTreeMap<&str, (&str, Sum)> = BTreeMap::new();
    let mut hours = vec![0; 7 * 24];
    let mut archived = folders.archive.is_some().then(Sum::default);
    for r in &saved {
        total += r.sum;
        by_channel.entry(&r.login).or_insert((&r.name, Sum::default())).1 += r.sum;
        spread(&mut hours, r.started_at, r.ended_at, &TimeZone::system());
        if let Some(archived) = archived.as_mut().filter(|_| folders.archived(r.file.as_deref().map(std::path::Path::new)) == Some(true)) {
            *archived += r.sum;
        }
    }
    let mut picture = db.prepare(concat!("SELECT ", picture!("?1")))?;
    let mut channels = by_channel
        .into_iter()
        .map(|(login, (name, sum))| {
            Ok(ChannelSum {
                login: login.into(),
                display_name: name.into(),
                profile_image_url: picture.query_row([login], |r| r.get(0))?,
                sum,
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()?;
    channels.sort_by_key(|c| std::cmp::Reverse(c.sum.seconds));

    let mut causes = BTreeMap::new();
    let mut filled = 0;
    let mut gaps = db.prepare(&format!(
        "SELECT cause, filled, SUM(MAX(0, to_at - from_at)) FROM gaps JOIN history ON history.id = gaps.history_id
         WHERE {counted} AND cause IN ('interrupted', 'ad', 'head', 'limit') GROUP BY cause, filled"
    ))?;
    for gap in gaps.query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, i64>(2)?)))? {
        match gap? {
            (_, true, secs) => filled += secs,
            (cause, false, secs) => drop(causes.insert(cause, secs)),
        }
    }
    drop((picture, gaps));
    drop(db);

    let (by, periods) = periods(&saved, days, now, &TimeZone::system());
    Ok(Stats {
        total,
        missing: causes.values().sum(),
        causes,
        filled,
        by,
        periods,
        channels,
        categories: categories(s, &saved.iter().map(|r| r.id).collect::<Vec<_>>())?,
        hours,
        transcoded: saved.iter().filter(|r| r.shrunk.is_some()).count() as i64,
        saved_bytes: saved.iter().filter_map(|r| r.shrunk).sum(),
        archived,
    })
}

/// Each category's recordings, in the trash or out of it.
pub(super) async fn by_category(s: &St, trashed: bool) -> Result<BTreeMap<String, Vec<i64>>, ApiError> {
    let s = s.clone();
    // off the async threads, as for `stats`
    let read = tokio::task::spawn_blocking(move || -> rusqlite::Result<_> {
        let (saved, unsaved): (Vec<i64>, Vec<(String, i64)>) = {
            let db = s.db.lock().unwrap();
            let saved = db
                .prepare("SELECT id FROM history WHERE status = 'done' AND (deleted_at IS NOT NULL) = ?1")?
                .query_map([trashed], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            // What these show can still change, so nothing of it is kept. CROSS JOIN: the few recordings first, then each
            // one's polls. Left to choose, SQLite reads every poll there is.
            let unsaved = db
                .prepare(
                    "SELECT DISTINCT e.game_name, e.history_id FROM history CROSS JOIN stream_events e ON e.history_id = history.id
                     WHERE status != 'done' AND (deleted_at IS NOT NULL) = ?1 AND COALESCE(e.game_name, '') != ''
                       AND (ended_at IS NULL OR e.at < ended_at)",
                )?
                .query_map([trashed], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            (saved, unsaved)
        };
        read_categories(&s, &saved)?;
        let mut all: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for (game, id) in unsaved {
            all.entry(game).or_default().push(id);
        }
        let known = s.categories.lock().unwrap();
        for id in saved {
            for (game, _) in known.get(&id).into_iter().flatten() {
                all.entry(game.clone()).or_default().push(id);
            }
        }
        Ok(all)
    });
    Ok(read.await??)
}

/// Reads the time these saved recordings spent in each category into `AppState::categories`. A category lasts from the
/// poll that saw it to the next one, or to the recording's end. A saved recording's times don't change, so each one's
/// are read once and kept, a few hundred recordings at a time: reading every poll of a large Library in one go would
/// hold the database for a second or more.
fn read_categories(s: &St, ids: &[i64]) -> rusqlite::Result<()> {
    let unread: Vec<i64> = {
        let known = s.categories.lock().unwrap();
        ids.iter().copied().filter(|id| !known.contains_key(id)).collect()
    };
    for some in unread.chunks(200) {
        // let go and taken again at once, the database would stay with this thread while others wait for it
        std::thread::sleep(std::time::Duration::from_millis(1));
        let list = some.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        // Kept before the database is let go: a cut or a delete that comes in between would have cleared what is then put
        // back. Both clear it once they have changed the tables.
        let db = s.db.lock().unwrap();
        // one deleted meanwhile gets no entry, which the next recording with its id would find
        let there: Vec<i64> = db
            .prepare(&format!("SELECT id FROM history WHERE id IN ({list}) AND status = 'done'"))?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let read: Vec<(i64, String, i64)> = db
            .prepare(&format!(
                "SELECT history_id, game, SUM(secs) FROM (
                    SELECT e.history_id, game_name AS game,
                           MAX(0, MIN(LEAD(e.at, 1, history.ended_at) OVER (PARTITION BY e.history_id ORDER BY e.at), history.ended_at) - e.at) AS secs
                    FROM stream_events e JOIN history ON history.id = e.history_id
                    WHERE e.history_id IN ({list}) AND history.ended_at IS NOT NULL
                 ) WHERE COALESCE(game, '') != '' GROUP BY history_id, game HAVING SUM(secs) > 0"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut known = s.categories.lock().unwrap();
        // also those without a category, so they aren't asked for again
        there.iter().for_each(|id| drop(known.insert(*id, Vec::new())));
        for (id, game, secs) in read {
            known.entry(id).or_default().push((game, secs));
        }
    }
    Ok(())
}

/// The ten categories these recordings spent the most time in.
fn categories(s: &St, ids: &[i64]) -> rusqlite::Result<Vec<(String, i64)>> {
    read_categories(s, ids)?;
    let known = s.categories.lock().unwrap();
    let mut sums: BTreeMap<&str, i64> = BTreeMap::new();
    for (game, secs) in ids.iter().filter_map(|id| known.get(id)).flatten() {
        *sums.entry(game).or_default() += secs;
    }
    let mut most: Vec<(String, i64)> = sums.into_iter().map(|(game, secs)| (game.to_string(), secs)).collect();
    most.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    most.truncate(10);
    Ok(most)
}

#[cfg(test)]
mod tests {
    use super::super::tests::call;
    use super::*;
    use crate::{seed, test_state};
    use jiff::{civil::date, tz::Offset};

    fn recording(started_at: i64, seconds: i64) -> Saved {
        let sum = Sum { recordings: 1, seconds, bytes: 10, watched: 0 };
        Saved {
            id: 1,
            login: "vexa".into(),
            name: "Vexa".into(),
            started_at,
            ended_at: started_at + seconds,
            sum,
            shrunk: None,
            file: None,
        }
    }

    #[test]
    fn spreads_recorded_time_over_the_hours_of_the_week() {
        // Sunday 2026-11-08 23:30 UTC, for an hour and a quarter: half an hour of Sunday's last hour, 45 minutes of Monday's first
        let sunday_evening = date(2026, 11, 8).at(23, 30, 0, 0).to_zoned_datetime(TimeZone::UTC).unwrap().timestamp().as_second();
        let mut hours = vec![0; 168];
        spread(&mut hours, sunday_evening, sunday_evening + 4500, &TimeZone::UTC);
        assert_eq!((hours[6 * 24 + 23], hours[0], hours.iter().sum::<i64>()), (1800, 2700, 4500));
        // where the clock is half an hour off UTC's, the hours still turn on the local hour
        let mut hours = vec![0; 168];
        spread(&mut hours, sunday_evening, sunday_evening + 3600, &TimeZone::fixed(Offset::from_seconds(5 * 3600 + 1800).unwrap()));
        assert_eq!((hours[5], hours[6]), (3600, 0), "Monday 5:00 to 6:00 there");
        // nothing for a recording that ends before it starts
        spread(&mut hours, sunday_evening, sunday_evening - 60, &TimeZone::UTC);
        assert_eq!(hours.iter().sum::<i64>(), 3600);
    }

    #[test]
    fn sums_by_day_for_a_short_span_and_by_month_for_a_long_one_without_holes() {
        let at = |month, day| date(2026, month, day).at(20, 0, 0, 0).to_zoned_datetime(TimeZone::UTC).unwrap().timestamp().as_second();
        let saved = [recording(at(11, 30), 3600), recording(at(11, 30) + 60, 600), recording(at(9, 2), 60)];
        let now = at(12, 2);
        let (by, days) = periods(&saved, 3, now, &TimeZone::UTC);
        let keys: Vec<(&str, i64)> = days.iter().map(|p| (p.key.as_str(), p.sum.seconds)).collect();
        assert_eq!((by, keys), ("day", vec![("2026-11-29", 0), ("2026-11-30", 4200), ("2026-12-01", 0), ("2026-12-02", 0)]));
        // all of them: from the oldest one's month on
        let (by, months) = periods(&saved, 0, now, &TimeZone::UTC);
        let keys: Vec<(&str, i64)> = months.iter().map(|p| (p.key.as_str(), p.sum.recordings)).collect();
        assert_eq!((by, keys), ("month", vec![("2026-09", 1), ("2026-10", 0), ("2026-11", 2), ("2026-12", 0)]));
        assert_eq!(periods(&[], 365, now, &TimeZone::UTC).1.len(), 13, "a year back from December is December to December");
        assert_eq!(periods(&[], 0, now, &TimeZone::UTC).1.len(), 1, "an empty Library has this month");
    }

    #[tokio::test]
    async fn counts_what_is_saved_by_channel_category_and_cause() {
        let s = test_state();
        let now = crate::now();
        let day = 86400;
        // 1: an hour, a minute of it lost for good, 5 minutes of ads filled in, a missed start of 2 minutes, watched by the admin;
        // 2: half an hour by the same channel, transcoded from 900 to 400 bytes; 3: a YouTube one from 40 days ago;
        // 4: in the trash; 5: failed; 6: still recording
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, display_name, started_at, ended_at, status, bytes, original_bytes, deleted_at) VALUES
                    (1, 'vexa', 'Vexa', {a}, {a} + 3600, 'done', 1000, NULL, NULL),
                    (2, 'vexa', 'VexaPlays', {b}, {b} + 1800, 'done', 400, 900, NULL),
                    (3, 'yt:UCmoss', 'Mossbeard', {c}, {c} + 600, 'done', 50, NULL, NULL),
                    (4, 'vexa', 'Vexa', {a}, {a} + 999, 'done', 7777, NULL, 5),
                    (5, 'vexa', 'Vexa', {a}, {a} + 999, 'failed', 7777, NULL, NULL),
                    (6, 'vexa', 'Vexa', {a}, NULL, 'recording', NULL, NULL, NULL);
                 INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES
                    (1, {a} + 100, {a} + 160, 'interrupted', 0), (1, {a} + 500, {a} + 800, 'ad', 1), (1, {a} - 120, {a}, 'head', 0),
                    (1, {a} + 1000, {a} + 1100, 'offline', 0), (1, {a} + 2000, {a} + 2030, 'limit', 0), (4, {a}, {a} + 500, 'interrupted', 0);
                 INSERT INTO stream_events(history_id, at, game_name) VALUES
                    (1, {a}, 'Just Chatting'), (1, {a} + 600, 'Elden Ring'), (1, {a} + 1200, 'Elden Ring'), (2, {b}, 'Just Chatting'),
                    (2, {b} + 60, NULL), (4, {a}, 'Trashed Game');
                 INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 3400, 0), ('admin', 2, 100, 0)",
                a = now - 3 * day,
                b = now - 2 * day,
                c = now - 40 * day,
            ),
        );
        let all = call(&s, "GET", "/stats", None, None).await.json();
        // its video is the hour without the lost minute, the half minute the recording limit held it back and the 100 s the
        // stream was offline
        assert_eq!(
            (&all["recordings"], &all["seconds"], &all["bytes"], &all["watched"]),
            (&json!(3), &json!(3410 + 1800 + 600), &json!(1450), &json!(1))
        );
        assert_eq!(
            (&all["missing"], &all["causes"], &all["filled"]),
            (&json!(210), &json!({ "interrupted": 60, "head": 120, "limit": 30 }), &json!(300))
        );
        assert_eq!((&all["transcoded"], &all["saved_bytes"], &all["archived"]), (&json!(1), &json!(500), &json!(null)));
        // the channel with the most recorded time first, under its newest name
        let channels: Vec<_> = all["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["display_name"].as_str().unwrap(), c["recordings"].as_i64().unwrap()))
            .collect();
        assert_eq!(channels, [("VexaPlays", 2), ("Mossbeard", 1)]);
        // Elden Ring from its first poll to the end, Just Chatting until then and for the minute before no category was set
        assert_eq!(all["categories"], json!([["Elden Ring", 3000], ["Just Chatting", 660]]));
        assert_eq!(
            (all["by"].as_str(), all["hours"].as_array().unwrap().iter().map(|n| n.as_i64().unwrap()).sum::<i64>()),
            (Some("month"), 6000)
        );

        // the last 30 days by day (31 of them, or 32 where the clock was set forward in between), and one service alone
        let month = call(&s, "GET", "/stats?days=30", None, None).await.json();
        assert_eq!((&month["recordings"], month["by"].as_str()), (&json!(2), Some("day")));
        assert!((31..=32).contains(&month["periods"].as_array().unwrap().len()));
        // a span beyond ten years is ten years, not a period for every day asked for
        let ages = call(&s, "GET", "/stats?days=95000000", None, None).await.json();
        assert_eq!(ages["recordings"], json!(3));
        assert!((120..=122).contains(&ages["periods"].as_array().unwrap().len()), "about 120 months");
        assert_eq!(call(&s, "GET", "/stats?days=-5", None, None).await.json()["recordings"], json!(3));
        let youtube = call(&s, "GET", "/stats?services=youtube", None, None).await.json();
        assert_eq!((&youtube["recordings"], &youtube["missing"], &youtube["categories"]), (&json!(1), &json!(0), &json!([])));
        assert_eq!(call(&s, "GET", "/stats?services=nothing", None, None).await.json()["recordings"], json!(0));

        // what is in the archive folder, once there is one
        let archive = crate::test_path("stats-archive");
        seed(
            &s,
            &format!(
                "INSERT INTO settings(key, value) VALUES ('archive_path', '{0}');
                 UPDATE history SET file = '{0}/vexa/two.mp4' WHERE id = 2; UPDATE history SET file = '/elsewhere/one.mp4' WHERE id = 1",
                archive.display()
            ),
        );
        let archived = call(&s, "GET", "/stats", None, None).await.json()["archived"].clone();
        assert_eq!((&archived["recordings"], &archived["bytes"]), (&json!(1), &json!(400)));

        // SQLite hands a deleted recording's id to the next one, which has its own categories
        crate::storage::forget(&s, 3).unwrap();
        seed(
            &s,
            &format!(
                "DELETE FROM history WHERE id IN (1, 2);
                 INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', {a}, {a} + 600, 'done');
                 DELETE FROM stream_events; INSERT INTO stream_events(history_id, at, game_name) VALUES (1, {a}, 'Chess')",
                a = now - day
            ),
        );
        crate::storage::forget(&s, 1).unwrap();
        // nor does a look that began before it was deleted leave one
        read_categories(&s, &[1]).unwrap();
        assert!(!s.categories.lock().unwrap().contains_key(&1));
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', {a}, {a} + 600, 'done');
                 INSERT INTO stream_events(history_id, at, game_name) VALUES (1, {a}, 'Valheim')",
                a = now - day
            ),
        );
        assert_eq!(call(&s, "GET", "/stats", None, None).await.json()["categories"], json!([["Valheim", 600]]));
    }
}
