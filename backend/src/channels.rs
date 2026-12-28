//! What a channel is recorded under beyond its schedules: rules and options, the streams it announces, raids it sends
//! viewers on to, and when it is usually live.

use crate::{Platform, St, api, db, now, plan::Plan, twitch};
use jiff::{ZonedDateTime, civil::Date};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio::time::Instant;

/// A channel's rules for starting a recording (only for "every stream" and planned schedules; "this
/// stream" and "next stream" are explicit requests) and its options. What a channel leaves unset comes
/// from its service's defaults (`or`), the same struct saved in the setting `rules_<service>`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Rules {
    /// Only streams in these categories; empty: any.
    pub games: Vec<String>,
    /// Not streams whose title contains one of these words; empty: the service's.
    pub exclude: Vec<String>,
    /// A channel's: no skip words at all, whatever its service sets.
    pub no_exclude: bool,
    /// Pause a running recording while its title contains one of the `exclude` words; it goes on in the same
    /// recording once they're gone. `None`: off.
    pub pause: Option<bool>,
    /// How long a recording goes on after such a word appears, so what is said about it is still recorded;
    /// `None`: 5 minutes.
    pub pause_minutes: Option<i64>,
    /// Only streams that start between these local hours (`from` included, `to` not; may wrap midnight).
    pub hours: Option<(u32, u32)>,
    /// Recordings shorter than this are thrown away. A channel's 0: none, whatever its service sets.
    pub min_minutes: Option<i64>,
    /// Save the chat; `None`: on.
    pub chat: Option<bool>,
    /// Transcribe its recordings; `None`: the global setting.
    pub transcribe: Option<bool>,
    /// Transcode its recordings without being asked; `None`: the global setting.
    pub transcode: Option<bool>,
    /// When the channel raids another, record the raided stream too; `None`: off.
    pub raids: Option<bool>,
    /// When a stream is noticed late, fetch what was missed; `None`: on for YouTube (its rewind window),
    /// off for Twitch (from the VOD after the stream, which every late start would wait for).
    pub from_start: Option<bool>,
    /// The same streams on other platforms (a simulcast), at most one per platform: their chat is saved
    /// with this channel's.
    pub twins: Vec<String>,
    /// How long a recording waits for the stream to come back before it is saved; `None`: 5 minutes.
    pub resume_minutes: Option<i64>,
    /// List the stream's titles on its recordings' pages, for channels whose title says what they are on;
    /// `None`: off.
    pub track_titles: Option<bool>,
    /// The root folder its recordings go into, one of `storage::roots`; `None`, or one that is no root any more:
    /// the download path.
    pub root: Option<String>,
    /// Who gets a recording slot when the limit is reached: 1 high, -1 low; `None`: normal (0).
    pub priority: Option<i64>,
    /// How its recordings are transcoded, each `None`: the service's, then Settings'; not merged by `or`, since
    /// arguments go with the level's encoder (`transcode::options`). "av1" or "hevc".
    pub transcode_codec: Option<String>,
    /// One of the codec's encoders; "": the first that works.
    pub transcode_encoder: Option<String>,
    /// The picked encoder's quality arguments (`transcode::check_args`); "": its own.
    pub transcode_args: Option<String>,
    /// Also re-encode videos already in the codec.
    pub transcode_same: Option<bool>,
}

/// A rule's minutes, 5 where it has none, in seconds: a year at most, so that a time they are added to can't overflow.
fn wait_secs(minutes: Option<i64>) -> i64 {
    minutes.unwrap_or(5).min(365 * 24 * 60) * 60
}

impl Rules {
    pub fn records_from_start(&self, login: &str) -> bool {
        self.from_start.unwrap_or(Platform::of(login).from_start())
    }

    pub fn chat(&self) -> bool {
        self.chat.unwrap_or(true)
    }

    pub fn raids(&self) -> bool {
        self.raids.unwrap_or(false)
    }

    pub fn track_titles(&self) -> bool {
        self.track_titles.unwrap_or(false)
    }

    pub fn resume_secs(&self) -> i64 {
        wait_secs(self.resume_minutes)
    }

    pub fn rank(&self) -> i64 {
        self.priority.unwrap_or(0)
    }

    pub fn pauses(&self) -> bool {
        self.pause.unwrap_or(false)
    }

    pub fn pause_secs(&self) -> i64 {
        wait_secs(self.pause_minutes)
    }

    /// These rules with what they leave unset taken from `defaults`; categories and twins are the
    /// channel's own.
    pub fn or(self, defaults: &Rules) -> Rules {
        Rules {
            exclude: match (self.no_exclude, self.exclude.is_empty()) {
                (true, _) => Vec::new(),
                (false, true) => defaults.exclude.clone(),
                (false, false) => self.exclude,
            },
            pause: self.pause.or(defaults.pause),
            pause_minutes: self.pause_minutes.or(defaults.pause_minutes),
            hours: self.hours.or(defaults.hours),
            min_minutes: self.min_minutes.or(defaults.min_minutes),
            chat: self.chat.or(defaults.chat),
            transcribe: self.transcribe.or(defaults.transcribe),
            transcode: self.transcode.or(defaults.transcode),
            raids: self.raids.or(defaults.raids),
            from_start: self.from_start.or(defaults.from_start),
            resume_minutes: self.resume_minutes.or(defaults.resume_minutes),
            track_titles: self.track_titles.or(defaults.track_titles),
            root: self.root.or_else(|| defaults.root.clone()),
            priority: self.priority.or(defaults.priority),
            ..self
        }
    }
}

/// Whether a channel can become part of a simulcast. One that is stays in it, also while its service isn't installed or
/// has no chat any more.
pub fn can_twin(login: &str) -> Result<(), String> {
    match Platform::of(login) {
        Platform::Other => Err("Other sites can't be twins".into()),
        Platform::Missing(_) => Err("This service isn't installed".into()),
        p if !p.has_chat() => Err(format!("{} channels can't be twins", p.name())),
        _ => Ok(()),
    }
}

/// Whether `login` and its `twins` can be one simulcast: one channel per platform, no other site, and schedules on at most
/// one of them (named in `scheduled`), which records it while the others are sources of chat.
pub fn group_ok(login: &str, twins: &[String], scheduled: &[String]) -> Result<(), String> {
    // by what their keys start with, which tells services apart that aren't installed, too
    let platforms: Vec<Option<&str>> = std::iter::once(login).chain(twins.iter().map(String::as_str)).map(crate::chat::src_of).collect();
    if twins.is_empty() {
        Ok(())
    } else if std::iter::once(login).chain(twins.iter().map(String::as_str)).any(|key| Platform::of(key) == Platform::Other) {
        Err("Other sites can't be twins".into())
    } else if platforms[1..].contains(&platforms[0]) {
        Err("A twin has to be on another platform".into())
    } else if platforms.iter().enumerate().any(|(i, p)| platforms[..i].contains(p)) {
        Err("One twin per platform".into())
    } else if let [first, second, ..] = scheduled {
        Err(format!("{first} and {second} both have schedules, but only one channel records a simulcast; remove the other's first"))
    } else {
        Ok(())
    }
}

/// Local hours `from` (included) to `to` (not), wrapping past midnight when `from > to`.
pub fn in_hours(hour: u32, (from, to): (u32, u32)) -> bool {
    if from <= to { (from..to).contains(&hour) } else { hour >= from || hour < to }
}

/// The local hour a stream started in, for the rules' hours: the same answer at every poll while it runs. A stream
/// whose platform gives no start counts from when it is seen.
pub fn start_hour(started_at: &str, seen: &ZonedDateTime) -> u32 {
    crate::rfc3339(started_at).map_or(seen.hour(), |t| t.to_zoned_datetime(seen.time_zone().clone()).hour()) as u32
}

/// The local day a stream started on, where the platform says when and that is less than 12 hours before it is `seen`:
/// a planned day also counts when the stream began on it and is first seen after midnight. One that has run for
/// longer is planned by the day it is seen on alone.
pub fn start_day(started_at: &str, seen: &ZonedDateTime) -> Option<Date> {
    let started = crate::rfc3339(started_at)?;
    let age = seen.timestamp().as_second() - started.as_second();
    (age < 12 * 3600).then(|| started.to_zoned_datetime(seen.time_zone().clone()).date())
}

pub fn valid_hours((from, to): (u32, u32)) -> bool {
    from <= 23 && to <= 24 && from != to
}

/// Whether a plan has the day it is `seen` on, or the day a stream began on when it is first seen after midnight.
/// `announced`: the days the channel announced streams for.
pub fn plan_has(plan: &Plan, announced: &[Date], started_at: &str, seen: &ZonedDateTime) -> bool {
    let days = [Some(seen.date()), start_day(started_at, seen)];
    days.iter().flatten().any(|day| plan.matches(*day) || (plan.announced && announced.contains(day)))
}

/// Which of a channel's rules, or its plan, leaves a stream out.
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum LeftOut {
    Category,
    Title,
    Hours,
    Day,
}

/// The rule that keeps a stream in `game` titled `title` that started in local `hour` (`start_hour`) from starting a
/// recording. A stream announced by EventSub has no game yet, so a category rule waits for the next poll.
fn left_out_by_rules(r: &Rules, game: &str, title: &str, hour: u32) -> Option<LeftOut> {
    if !r.games.is_empty() && !r.games.iter().any(|g| category_matches(g, game)) {
        Some(LeftOut::Category)
    } else if skip_word(r, title).is_some() {
        Some(LeftOut::Title)
    } else {
        r.hours.filter(|h| !in_hours(hour, *h)).map(|_| LeftOut::Hours)
    }
}

pub fn allows(r: &Rules, game: &str, title: &str, hour: u32) -> bool {
    left_out_by_rules(r, game, title, hour).is_none()
}

/// Why none of a channel's schedules starts a recording of its `stream`, as the recorder decides it (`recorder::step`): for
/// its page, which shows the stream as live. None where one records whatever the rules say, or the user stopped it.
pub fn left_out(
    schedules: &[db::Schedule],
    r: &Rules,
    announced: &[Date],
    stream: &twitch::StreamInfo,
    seen: &ZonedDateTime,
) -> Option<LeftOut> {
    if schedules.is_empty() || schedules.iter().any(|sch| sch.once() || sch.paused()) {
        return None;
    }
    let planned = |plan: &Plan| plan_has(plan, announced, &stream.started_at, seen);
    if schedules.iter().all(|sch| sch.kind == "planned" && !sch.plan.as_ref().is_some_and(planned)) {
        return Some(LeftOut::Day);
    }
    left_out_by_rules(r, &stream.game_name, &stream.title, start_hour(&stream.started_at, seen))
}

/// `*` in an entry stands for any text; without one the whole name has to match. Case is ignored for every letter.
fn category_matches(entry: &str, game: &str) -> bool {
    let (entry, game) = (entry.trim().to_lowercase(), game.to_lowercase());
    let mut pieces = entry.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = game.strip_prefix(first) else { return false };
    let Some(last) = pieces.next_back() else { return rest.is_empty() };
    for piece in pieces {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// The first of the rules' skip words that `title` contains, as typed.
pub fn skip_word<'a>(r: &'a Rules, title: &str) -> Option<&'a str> {
    let title = title.to_lowercase();
    r.exclude.iter().map(|w| w.trim()).find(|w| !w.is_empty() && title.contains(&w.to_lowercase()))
}

/// The skip word in `title` that a running recording pauses for, where the rules pause for one.
pub fn pausing_word<'a>(r: &'a Rules, title: &str) -> Option<&'a str> {
    skip_word(r, title).filter(|_| r.pauses())
}

/// The rules a channel is recorded under: its own, then its service's defaults.
pub fn rules(db: &Connection, login: &str) -> Rules {
    own_rules(db, login).or(&service_rules(db, Platform::of(login)))
}

/// What the channel itself sets.
pub fn own_rules(db: &Connection, login: &str) -> Rules {
    json_row(db, "SELECT rules FROM channel_rules WHERE login = ?1", login)
}

pub fn service_rules(db: &Connection, platform: Platform) -> Rules {
    service_row(db, platform, "rules")
}

/// The settings with the services' default rules and cleanup rules.
pub fn service_keys() -> Vec<String> {
    let platforms = Platform::all();
    ["rules", "retention"].into_iter().flat_map(|what| platforms.iter().filter_map(move |p| p.setting(what))).collect()
}

/// What a service's setting `what` holds (`Platform::setting`): nothing for one that isn't installed and never was.
pub fn service_row<T: serde::de::DeserializeOwned + Default>(db: &Connection, platform: Platform, what: &str) -> T {
    platform.setting(what).map(|key| json_row(db, "SELECT value FROM settings WHERE key = ?1", &key)).unwrap_or_default()
}

/// The JSON in the one column `sql` selects for `key`, or the default when it is missing or broken.
pub fn json_row<T: serde::de::DeserializeOwned + Default>(db: &Connection, sql: &str, key: &str) -> T {
    db.query_row(sql, [key], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

/// Keeps the picture the platform reports for a channel; an empty one (Kick's when unreachable) changes nothing.
pub fn save_picture(db: &Connection, login: &str, url: &str) -> rusqlite::Result<()> {
    if !url.is_empty() {
        db.execute("INSERT OR REPLACE INTO channel_pictures(login, url) VALUES (?1, ?2)", [login, url])?;
    }
    Ok(())
}

/// Keeps the page an extension names for a channel, unless it names none; whether that is news.
pub fn save_page(db: &Connection, login: &str, url: Option<&str>) -> rusqlite::Result<bool> {
    let Some(url) = url else { return Ok(false) };
    let keep = "INSERT INTO channel_pages(login, url) VALUES (?1, ?2)
                ON CONFLICT(login) DO UPDATE SET url = excluded.url WHERE url != excluded.url";
    Ok(db.execute(keep, [login, url])? > 0)
}

pub fn save_rules(db: &Connection, login: &str, r: &Rules) -> rusqlite::Result<()> {
    if *r == Rules::default() {
        db.execute("DELETE FROM channel_rules WHERE login = ?1", [login])?;
    } else {
        db.execute(
            "INSERT OR REPLACE INTO channel_rules(login, rules) VALUES (?1, ?2)",
            params![login, serde_json::to_string(r).unwrap()],
        )?;
    }
    Ok(())
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Usual {
    /// 1 = Monday … 7 = Sunday.
    pub weekdays: Vec<u32>,
    /// Local time, "HH:MM".
    pub at: String,
}

/// When a channel usually goes live, from the local `(weekday, minute of the day)` its past streams
/// started at: the weekdays at least a fifth of them (and two or more) fell on, and the median time on
/// those days. `None` with fewer than 3 streams or no such weekday.
/// ponytail: the median ignores midnight wrap-around, so a channel live around 00:00 gets an odd time.
pub fn usually_live(starts: &[(u32, u32)]) -> Option<Usual> {
    if starts.len() < 3 {
        return None;
    }
    let mut count = [0usize; 8];
    for (day, _) in starts {
        count[*day as usize] += 1;
    }
    let weekdays: Vec<u32> = (1..=7).filter(|d| count[*d as usize] >= 2 && count[*d as usize] * 5 >= starts.len()).collect();
    let mut minutes: Vec<u32> = starts.iter().filter(|(d, _)| weekdays.contains(d)).map(|(_, m)| *m).collect();
    minutes.sort_unstable();
    let m = *minutes.get(minutes.len() / 2)?;
    Some(Usual { weekdays, at: format!("{:02}:{:02}", m / 60, m % 60) })
}

/// Usually-live predictions for every channel with recordings of the last 90 days.
pub fn usual_times(db: &Connection) -> rusqlite::Result<BTreeMap<String, Usual>> {
    let rows: Vec<(String, i64)> = db
        .prepare(
            "SELECT login, MIN(COALESCE(stream_started_at, started_at)) FROM history
             WHERE started_at > ?1 GROUP BY login, COALESCE(stream_id, id)",
        )?
        .query_map([now() - 90 * 86400], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut starts: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    for (login, at) in rows {
        let t = crate::local(at);
        let minute = i32::from(t.hour()) * 60 + i32::from(t.minute());
        starts.entry(login).or_default().push((t.weekday().to_monday_one_offset() as u32, minute as u32));
    }
    Ok(starts.into_iter().filter_map(|(login, s)| Some((login, usually_live(&s)?))).collect())
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Announced {
    pub start: i64,
    pub end: Option<i64>,
    pub title: String,
    pub category: Option<String>,
}

/// What each channel announced from now on (and still running), soonest first.
pub fn announced(db: &Connection) -> rusqlite::Result<BTreeMap<String, Vec<Announced>>> {
    let mut out: BTreeMap<String, Vec<Announced>> = BTreeMap::new();
    let rows = db
        .prepare("SELECT login, start_at, end_at, title, category FROM announced WHERE COALESCE(end_at, start_at + 14400) > ?1 ORDER BY start_at")?
        .query_map([now()], |r| Ok((r.get::<_, String>(0)?, Announced { start: r.get(1)?, end: r.get(2)?, title: r.get(3)?, category: r.get(4)? })))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (login, a) in rows {
        out.entry(login).or_default().push(a);
    }
    Ok(out)
}

/// The local days in `from..=to` on which `login` announced a stream.
pub fn announced_days(db: &Connection, login: &str, from: Date, to: Date) -> Vec<Date> {
    let starts: Vec<i64> = db
        .prepare("SELECT start_at FROM announced WHERE login = ?1")
        .and_then(|mut st| st.query_map([login], |r| r.get(0))?.collect())
        .unwrap_or_default();
    let mut days: Vec<Date> = starts.into_iter().map(|t| crate::local(t).date()).filter(|d| (from..=to).contains(d)).collect();
    days.sort();
    days.dedup();
    days
}

#[derive(Deserialize)]
struct Segment {
    start_time: String,
    end_time: Option<String>,
    title: String,
    canceled_until: Option<String>,
    category: Option<Category>,
}

#[derive(Deserialize)]
struct Category {
    name: String,
}

/// How far ahead announced streams are kept.
const HORIZON: i64 = 14 * 86400;

/// Every 6 hours, the next two weeks of each scheduled channel's Twitch schedule and of YouTube's scheduled streams; a
/// channel added in between is read at once.
pub async fn schedule_loop(s: St) {
    let mut events = s.events.subscribe();
    let mut asked: HashSet<String> = HashSet::new();
    let (mut failed, mut next) = (0, Instant::now());
    loop {
        let due = Instant::now() >= next;
        if due {
            // every channel is read now, with the settings as they are: what was said before asks for no run of its own
            events = events.resubscribe();
        }
        let mut keys: Vec<String> =
            db::schedules(&s.db.lock().unwrap(), None).map(|sch| sch.into_iter().map(|sch| sch.login).collect()).unwrap_or_default();
        keys.dedup();
        if s.setting("client_id").unwrap_or_default().is_empty() {
            // no app to ask Twitch with: its channels are read once there is one
            keys.retain(|k| Platform::of(k) != Platform::Twitch);
        }
        asked.retain(|k| keys.contains(k));
        keys.retain(|k| due || !asked.contains(k));
        // Kick and other sites have no schedule to import
        let of = |platform| keys.iter().filter(|k| Platform::of(k) == platform).cloned().collect::<Vec<String>>();
        let (twitch, youtube) = (import_schedules(&s, &of(Platform::Twitch)).await, import_youtube(&s, &of(Platform::YouTube)).await);
        asked.extend(keys);
        if due {
            failed = if twitch && youtube { 0 } else { failed + 1 };
            next = Instant::now() + next_import(failed);
        } else if !(twitch && youtube) {
            failed = failed.max(1);
            next = next.min(Instant::now() + next_import(1));
        }
        let settings_changed = async {
            loop {
                if let what @ (Ok("schedules" | "settings") | Err(_)) = events.recv().await {
                    return what == Ok("settings");
                }
            }
        };
        // new settings may bring what a failed run lacked; "schedules" doesn't count, as every import sends it itself
        if tokio::time::timeout_at(next, settings_changed).await == Ok(true) && failed > 0 {
            next = Instant::now();
        }
    }
}

/// How long until the announced streams are read again: 6 hours. After `failed` runs in a row that couldn't read every
/// channel, 10 minutes, then twice as long each time, as a channel that is gone fails every run.
fn next_import(failed: u32) -> Duration {
    const EVERY: u64 = 6 * 3600;
    Duration::from_secs(match failed {
        0 => EVERY,
        n => (600u64 << (n - 1).min(6)).min(EVERY),
    })
}

/// The streams the YouTube channels scheduled; whether every channel could be read.
async fn import_youtube(s: &St, keys: &[String]) -> bool {
    let mut complete = true;
    for key in keys {
        complete &= keep_announced(s, key, crate::youtube::announced(s, key, HORIZON).await);
    }
    if !keys.is_empty() {
        s.changed("schedules");
    }
    complete
}

/// The channels' Twitch schedules; whether every channel could be read.
async fn import_schedules(s: &St, logins: &[String]) -> bool {
    if logins.is_empty() {
        return true;
    }
    let users = match twitch::users(s, logins).await {
        Ok(users) => users,
        Err(e) => {
            warn!("twitch schedules: {e}");
            return false;
        }
    };
    let mut complete = true;
    for user in users {
        complete &= keep_announced(s, &user.login, twitch_schedule(s, &user.id).await);
    }
    s.changed("schedules");
    complete
}

async fn twitch_schedule(s: &St, user_id: &str) -> Result<Vec<Announced>, String> {
    let segments: Option<Vec<Segment>> =
        match twitch::request(s, reqwest::Method::GET, "schedule", &[("broadcaster_id", user_id), ("first", "25")], None).await {
            Ok(mut v) => serde_json::from_value(v["data"]["segments"].take()).map_err(|e| e.to_string())?,
            // a channel without a schedule
            Err(twitch::Error::Status(reqwest::StatusCode::NOT_FOUND, _)) => None,
            Err(e) => return Err(e.to_string()),
        };
    let time = |t: &str| crate::rfc3339(t).map(|t| t.as_second());
    let announced = segments.into_iter().flatten().filter(|seg| seg.canceled_until.is_none()).filter_map(|seg| {
        let start = time(&seg.start_time).filter(|t| *t < now() + HORIZON)?;
        Some(Announced { start, end: seg.end_time.as_deref().and_then(time), title: seg.title, category: seg.category.map(|c| c.name) })
    });
    Ok(announced.collect())
}

/// Keeps what was `read` of a channel's announcements, and says whether that worked. One that couldn't be read keeps those
/// it had: they are the days its planned schedule records on.
fn keep_announced(s: &St, login: &str, read: Result<Vec<Announced>, String>) -> bool {
    let kept = read.and_then(|streams| save_announced(&s.db.lock().unwrap(), login, &streams).map_err(|e| e.to_string()));
    if let Err(e) = &kept {
        warn!("[{login}] announced streams: {e}");
    }
    kept.is_ok()
}

/// Replaces the streams `login` announced.
fn save_announced(db: &Connection, login: &str, streams: &[Announced]) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM announced WHERE login = ?1", [login])?;
    for a in streams {
        tx.execute(
            "INSERT INTO announced(login, start_at, end_at, title, category) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![login, a.start, a.end, a.title, a.category],
        )?;
    }
    tx.commit()
}

/// The channel `from` raided `to`: with the raids option on, `to`'s stream is recorded like "this stream", ranked at the
/// recording limit as `from` is.
pub async fn raided(s: &St, from: &str, to: &str) {
    let (follow, quality) = {
        let db = s.db.lock().unwrap();
        let quality = db::schedules(&db, Some(from)).ok().and_then(|sch| sch.into_iter().next()).map(|sch| sch.quality);
        (rules(&db, from).raids(), quality)
    };
    let (true, Some(quality)) = (follow, quality) else { return };
    match api::schedules::raid(s, from, to, &quality).await {
        Ok(name) => s.activity("raid", to, None, format!("{from} raided {name}: recording {name}'s stream")),
        Err(e) => warn!("[{from}] raid to {to} not recorded: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::test_db,
        twitch::tests::{app_token, data, mock, mock_app, set, stream_json, user_json},
    };
    use jiff::{ToSpan, civil::date, tz::TimeZone};
    use serde_json::{Value, json};

    #[test]
    fn takes_what_a_channel_leaves_unset_from_its_service() {
        let defaults = Rules {
            exclude: vec!["rerun".into()],
            min_minutes: Some(30),
            chat: Some(false),
            resume_minutes: Some(10),
            track_titles: Some(true),
            transcode: Some(false),
            pause: Some(true),
            priority: Some(1),
            games: vec!["ignored".into()],
            ..Default::default()
        };
        let own = Rules { min_minutes: Some(5), games: vec!["Chess".into()], pause_minutes: Some(2), ..Default::default() };
        let r = own.or(&defaults);
        assert_eq!((r.exclude.clone(), r.min_minutes, r.chat(), r.resume_secs()), (vec!["rerun".to_string()], Some(5), false, 600));
        assert_eq!((r.pauses(), r.pause_secs()), (true, 120));
        assert_eq!((Rules::default().pauses(), Rules::default().pause_secs()), (false, 300));
        // far more than anything goes on for: a year, which still adds up with a time
        let endless = Rules { resume_minutes: Some(153_722_867_280_912_931), pause_minutes: Some(i64::MAX), ..Default::default() };
        assert_eq!((endless.resume_secs(), endless.pause_secs()), (365 * 86400, 365 * 86400));
        assert!(r.track_titles() && !Rules::default().track_titles());
        assert_eq!(r.games, vec!["Chess".to_string()]); // categories are the channel's own
        assert_eq!((r.transcode, Rules { transcode: Some(true), ..Default::default() }.or(&defaults).transcode), (Some(false), Some(true)));
        assert_eq!((Rules::default().chat(), Rules::default().raids(), Rules::default().resume_secs()), (true, false, 300));
        let low = Rules { priority: Some(-1), ..Default::default() }.or(&defaults);
        assert_eq!((low.rank(), r.rank(), Rules::default().rank()), (-1, 1, 0));
        // the root folder: the channel's own, else its service's, else none (the download path)
        let on = |root: &str| Rules { root: Some(root.into()), ..Default::default() };
        assert_eq!(Rules::default().or(&on("/mnt/twitch")).root.as_deref(), Some("/mnt/twitch"));
        assert_eq!(on("/mnt/vexa").or(&on("/mnt/twitch")).root.as_deref(), Some("/mnt/vexa"));
        assert_eq!(Rules::default().or(&Rules::default()).root, None);
    }

    #[test]
    fn applies_rules() {
        let any = Rules::default();
        assert!(allows(&any, "", "", 3));
        let r = Rules {
            games: vec!["Elden Ring".into()],
            exclude: vec!["rerun".into(), " ".into()],
            hours: Some((18, 2)),
            ..Default::default()
        };
        assert!(allows(&r, "elden ring", "Day 4, blind", 20));
        assert!(allows(&r, "Elden Ring", "late night", 1)); // the window wraps midnight
        // the reason is what the channel's page says
        let why = |game: &str, title: &str, hour| left_out_by_rules(&r, game, title, hour);
        assert_eq!(why("Just Chatting", "Day 4", 20), Some(LeftOut::Category));
        assert_eq!(why("Elden Ring", "RERUN of day 3", 20), Some(LeftOut::Title));
        assert_eq!(why("Elden Ring", "Day 4", 12), Some(LeftOut::Hours));
        assert_eq!(why("", "Day 4", 20), Some(LeftOut::Category)); // game not known yet: wait for the poll
        assert!(!allows(&r, "Just Chatting", "Day 4", 20));
        assert_eq!(skip_word(&r, "RERUN of day 3"), Some("rerun"));
        // a running recording pauses for one only where the rules say so
        assert_eq!(pausing_word(&r, "RERUN of day 3"), None);
        let pausing = Rules { exclude: vec![" VOD ".into()], pause: Some(true), ..Default::default() };
        assert_eq!(pausing_word(&pausing, "switching to vod, good night"), Some("VOD"));
        assert_eq!(pausing_word(&pausing, "Day 4"), None);
    }

    #[test]
    fn categories_take_wildcards() {
        let only = |entry: &str, game: &str| allows(&Rules { games: vec![entry.into()], ..Default::default() }, game, "", 0);
        assert!(only(" Elden Ring ", "elden ring"));
        assert!(!only("NieR", "NieR:Automata")); // without `*` the whole name
        assert!(only("NieR*", "NieR:Automata"));
        assert!(only("NieR*", "nier"));
        assert!(!only("NieR*", "Replicant NieR"));
        assert!(only("*Souls*", "Dark Souls III"));
        assert!(only("*souls", "Demon's Souls"));
        assert!(!only("*souls", "Souls of Chronos"));
        assert!(only("Warhammer 40*", "Warhammer 40,000: Space Marine 2"));
        assert!(only("w*h*r 40*2", "Warhammer 40,000: Space Marine 2"));
        assert!(!only("w*h*r 40*3", "Warhammer 40,000: Space Marine 2"));
        assert!(!only("ab*ba", "aba")); // the start and the end don't share letters
        assert!(only("POKÉMON*", "Pokémon Legends: Z-A"));
        assert!(only("*", "Just Chatting"));
        assert!(only("*", ""));
    }

    #[test]
    fn a_channel_turns_off_what_its_service_sets() {
        let service = Rules { exclude: vec!["rerun".into()], min_minutes: Some(30), ..Default::default() };
        let own = Rules { no_exclude: true, min_minutes: Some(0), ..Default::default() };
        let rules = own.or(&service);
        assert_eq!((rules.exclude.len(), rules.min_minutes), (0, Some(0)));
        assert!(allows(&rules, "", "RERUN of day 3", 12));
    }

    /// 2026-11-02 at this time where the clock is an hour ahead of UTC's.
    fn an_hour_ahead(hour: i8, minute: i8) -> ZonedDateTime {
        date(2026, 11, 2).at(hour, minute, 0, 0).to_zoned_datetime(TimeZone::fixed(jiff::tz::offset(1))).unwrap()
    }

    /// The moment this server's clock shows `hour` on `day`.
    fn at(day: Date, hour: i8) -> i64 {
        day.at(hour, 0, 0, 0).to_zoned_datetime(TimeZone::system()).unwrap().timestamp().as_second()
    }

    #[test]
    fn a_stream_counts_for_the_day_it_started_on_while_it_is_young() {
        let seen = &an_hour_ahead(0, 10);
        let day = |d| Some(date(2026, 11, d));
        // started at 23:50 local time, first seen after midnight
        assert_eq!(start_day("2026-11-01T22:50:00Z", seen), day(1));
        assert_eq!(start_day("2026-11-01T23:05:00Z", seen), day(2));
        // running since the morning before, or without a start from the platform
        assert_eq!(start_day("2026-11-01T08:00:00Z", seen), None);
        assert_eq!(start_day("", seen), None);
    }

    #[test]
    fn hours_go_by_when_the_stream_started() {
        let seen = an_hour_ahead;
        let allowed = |hours, started: &str, seen: ZonedDateTime| {
            allows(&Rules { hours: Some(hours), ..Default::default() }, "", "", start_hour(started, &seen))
        };
        // started at 23:50, first seen after midnight
        assert!(allowed((20, 24), "2026-11-01T22:50:00Z", seen(0, 10)));
        // started at 18:00 and still live at 20:00
        assert!(!allowed((20, 24), "2026-11-02T17:00:00Z", seen(20, 0)));
        // a window past midnight
        assert!(allowed((22, 2), "2026-11-02T00:30:00Z", seen(3, 0)));
        // no start from the platform: when it is seen
        assert!(allowed((20, 24), "", seen(21, 0)));
    }

    #[test]
    fn predicts_when_a_channel_is_usually_live() {
        let mon = |m| (1, m);
        let thu = |m| (4, m);
        let starts = [mon(20 * 60), mon(20 * 60 + 10), thu(19 * 60 + 50), thu(20 * 60 + 5), (6, 14 * 60)];
        assert_eq!(usually_live(&starts), Some(Usual { weekdays: vec![1, 4], at: "20:05".into() }));
        assert_eq!(usually_live(&starts[..2]), None);
        assert_eq!(usually_live(&[(1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0)]), None); // no pattern
    }

    #[test]
    fn checks_simulcast_twins() {
        let yt = "yt:UCSJ4gkVC6NrvII8umztf0Ow";
        let ok = |login: &str, twins: &[&str], scheduled: &[&str]| {
            group_ok(
                login,
                &twins.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                &scheduled.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(ok("vexaplays", &["mossbeard"], &[]), Err("A twin has to be on another platform".into()));
        assert_eq!(ok("vexaplays", &[yt, "yt:UCx"], &[]), Err("One twin per platform".into()));
        assert!(ok("web:example.tv-vexa", &[], &["vexa"]).is_ok()); // a site alone is no group
        assert_eq!(ok("vexaplays", &["web:example.tv-vexa"], &[]), Err("Other sites can't be twins".into()));
        assert_eq!(ok("web:example.tv-vexa", &["vexaplays"], &[]), Err("Other sites can't be twins".into()));
        assert!(ok(yt, &["vexaplays", "kick:vexa"], &["VexaPlays"]).is_ok()); // one of them records
        // an extension's, if it saves the chat; one that is a twin stays one also without
        crate::services::extension::tests::registered("hotel3", serde_json::json!({}));
        crate::services::extension::tests::registered("india3", serde_json::json!({ "chat": false }));
        assert!(ok("vexaplays", &["hotel3:vexa", "india3:vexa", "zx:vexa", "zv:vexa"], &["VexaPlays"]).is_ok());
        assert_eq!(ok("vexaplays", &["hotel3:vexa", "hotel3:moss"], &[]), Err("One twin per platform".into()));
        assert_eq!(ok("vexaplays", &["zx:vexa", "zx:moss"], &[]), Err("One twin per platform".into()));
        assert_eq!((can_twin("hotel3:vexa"), can_twin("vexaplays")), (Ok(()), Ok(())));
        assert_eq!(can_twin("india3:vexa"), Err("Demo channels can't be twins".into()));
        assert_eq!(can_twin("zx:vexa"), Err("This service isn't installed".into()));
        assert!(ok(yt, &["vexaplays"], &["VexaPlays", "Vexa"]).unwrap_err().starts_with("VexaPlays and Vexa both have schedules"));
    }

    #[test]
    fn saves_rules_and_drops_default_ones() {
        let db = test_db();
        let r = Rules { games: vec!["Elden Ring".into()], twins: vec!["yt:UCx".into()], ..Default::default() };
        save_rules(&db, "vexa", &r).unwrap();
        assert_eq!(rules(&db, "vexa"), r);
        save_rules(&db, "vexa", &Rules::default()).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM channel_rules", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(rules(&db, "nobody"), Rules::default());
    }

    #[test]
    fn records_youtube_from_the_start_unless_told_otherwise() {
        let r = Rules::default();
        assert!(!r.records_from_start("vexa") && r.records_from_start("yt:UCx"));
        assert!(Rules { from_start: Some(true), ..r }.records_from_start("vexa"));
    }

    #[test]
    fn predicts_from_the_streams_of_the_last_90_days() {
        let db = test_db();
        // calendar days, not instants: a week back across a DST change is an hour off and can be another day
        let today = crate::local(now()).date();
        let at = |weeks_ago: i64, hour| at(today - weeks_ago.weeks(), hour);
        let rows = [(1, "s1", at(1, 20)), (2, "s1", at(1, 23)), (3, "s2", at(2, 20)), (4, "s3", at(3, 20)), (5, "s0", at(20, 9))];
        for (id, stream, started) in rows {
            db.execute(
                "INSERT INTO history(id, login, stream_id, started_at, status) VALUES (?1, 'vexa', ?2, ?3, 'done')",
                params![id, stream, started],
            )
            .unwrap();
        }
        let weekday = today.weekday().to_monday_one_offset() as u32;
        // s1's two parts count once, by their start; the stream 20 weeks ago is too old
        assert_eq!(usual_times(&db).unwrap()["vexa"], Usual { weekdays: vec![weekday], at: "20:00".into() });
    }

    #[test]
    fn lists_announced_streams_from_now_on() {
        let db = test_db();
        let t = now();
        let local = |d, h| at(date(2026, 3, d), h);
        let rows = [
            ("a", t - 86400, None),
            ("a", t + 7200, Some(t + 9000)),
            ("a", t - 3600, None), // still running: 4 hours by default
            ("b", t + 100, None),
            ("c", local(10, 20), None),
            ("c", local(10, 22), None),
            ("c", local(12, 20), None),
            ("c", local(31, 23) + 7200, None),
        ];
        for (login, start, end) in rows {
            db.execute("INSERT INTO announced(login, start_at, end_at, title) VALUES (?1, ?2, ?3, 'x')", params![login, start, end])
                .unwrap();
        }
        let soon = announced(&db).unwrap();
        assert_eq!(soon["a"].iter().map(|a| a.start).collect::<Vec<_>>(), [t - 3600, t + 7200]);
        assert_eq!((soon["b"].len(), soon.contains_key("c")), (1, false));
        let day = |d| date(2026, 3, d);
        assert_eq!(announced_days(&db, "c", day(1), day(31)), [day(10), day(12)]);
    }

    #[tokio::test]
    async fn imports_the_announced_streams_of_scheduled_channels() {
        let (soon, far) = (now() + 3600, now() + 20 * 86400);
        let rfc = |t: i64| jiff::Timestamp::from_second(t).unwrap().to_string();
        let segment = |start: i64, title: &str, canceled: Option<String>| json!({ "start_time": rfc(start), "end_time": rfc(start + 7200), "title": title, "canceled_until": canceled, "category": { "name": "Elden Ring" } });
        let segments = json!({ "segments": [segment(soon, "Day 5", None), segment(soon + 86400, "Off", Some(rfc(soon))), segment(far, "Later", None)] });
        let (s, log) = mock(move |req| match req {
            r if r.contains("client_secret=bad") => (400, Value::Null),
            r if r.contains("oauth2/token") => app_token(),
            r if r.contains("/helix/users") => data(json!([user_json("1", "alice"), user_json("2", "bob")])),
            r if r.contains("broadcaster_id=1") => (200, json!({ "data": segments })),
            r if r.contains("broadcaster_id=2") => (404, json!("no schedule")),
            r if r.contains("/youtubei/v1/browse") => (200, crate::youtube_fixture("browse_streams.json")),
            r if r.contains("/youtubei/v1/player") => (200, crate::youtube_fixture("player_upcoming.json")),
            _ => (500, Value::Null),
        })
        .await;
        set(&s, &[("client_secret", "bad"), ("client_id", "")]);
        // a fresh install: neither channels nor Twitch's Client ID yet
        let task = tokio::spawn(schedule_loop(s.clone()));
        tokio::task::yield_now().await;
        let yt = "yt:UCoMdktPbSTixAyNGwb-UYkQ";
        crate::seed(&s, &format!(
                "INSERT INTO schedules(login, kind, quality) VALUES ('alice', 'always', 'best'), ('bob', 'always', 'best'), ('{yt}', 'always', 'best');
                 INSERT INTO announced(login, start_at, title) VALUES ('alice', 1, 'old'), ('{yt}', 1, 'old');"
            ));
        // an import that read something ends with an event of its own
        let imports_at = async |what| {
            s.changed(what);
            let mut events = s.events.subscribe();
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("nothing imported");
            assert_eq!(event, Ok("schedules"));
        };
        // the channels are added, then the Client ID with a wrong secret, then the right one
        imports_at("schedules").await;
        set(&s, &[("client_id", "cid")]);
        s.changed("settings");
        crate::until(|| log.lock().unwrap().iter().any(|r| r.contains("client_secret=bad"))).await;
        set(&s, &[("client_secret", "sec")]);
        imports_at("settings").await;
        task.abort();

        let db = s.db.lock().unwrap();
        let rows = |login: &str| -> Vec<(i64, Option<i64>, String, Option<String>)> {
            db.prepare("SELECT start_at, end_at, title, category FROM announced WHERE login = ?1 ORDER BY start_at, rowid")
                .unwrap()
                .query_map([login], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(rows("alice"), [(soon, Some(soon + 7200), "Day 5".into(), Some("Elden Ring".into()))]);
        assert!(rows("bob").is_empty());
        let title = "US midterms 2026 | Full Sky News coverage and analysis".to_string();
        assert_eq!(rows(yt), vec![(1793743200, None, title, None); 3]); // the channel's three upcoming streams
        assert!(log.lock().unwrap().iter().any(|r| r.starts_with("GET /helix/users?login=alice&login=bob ")));
    }

    #[tokio::test]
    async fn a_channel_that_cant_be_read_keeps_its_streams_and_holds_up_no_other() {
        let soon = jiff::Timestamp::from_second(now() + 3600).unwrap().to_string();
        let (s, log) = mock_app(move |req| match req {
            r if r.contains("/helix/users") => data(json!([user_json("1", "alice"), user_json("2", "bob"), user_json("3", "carol")])),
            r if r.contains("broadcaster_id=1") => (500, Value::Null),
            r if r.contains("broadcaster_id=2") => (200, json!({ "data": { "segments": [{ "start_time": soon, "title": "New" }] } })),
            r if r.contains("broadcaster_id=3") => (200, json!({ "data": { "segments": "something else" } })),
            // a terminated channel: an answer without the channel in it
            r if r.contains("/youtubei/v1/browse") && r.contains("UCdead") => (200, json!({ "alerts": [] })),
            r if r.contains("/youtubei/v1/browse") => (200, crate::youtube_fixture("browse_streams.json")),
            r if r.contains("/youtubei/v1/player") => (200, crate::youtube_fixture("player_upcoming.json")),
            _ => (500, Value::Null),
        })
        .await;
        let twitch = ["alice", "bob", "carol"].map(String::from);
        let youtube = ["yt:UCdead", "yt:UCoMdktPbSTixAyNGwb-UYkQ"].map(String::from);
        // nothing to ask: nothing failed either
        assert!(import_schedules(&s, &[]).await && import_youtube(&s, &[]).await);
        assert!(log.lock().unwrap().is_empty());
        for login in twitch.iter().chain(&youtube) {
            let old = Announced { start: 1, end: None, title: "Old".into(), category: None };
            save_announced(&s.db.lock().unwrap(), login, &[old]).unwrap();
        }
        assert!(!import_schedules(&s, &twitch).await);
        assert!(!import_youtube(&s, &youtube).await);
        let titles = |login: &String| {
            crate::one::<String>(&s, &format!("SELECT group_concat(DISTINCT title) FROM announced WHERE login = '{login}'"))
        };
        assert_eq!(twitch.each_ref().map(titles), ["Old", "New", "Old"]);
        assert_eq!(youtube.each_ref().map(titles), ["Old", "US midterms 2026 | Full Sky News coverage and analysis"]);
    }

    #[tokio::test]
    async fn settings_saved_together_read_the_channels_once_more() {
        // a terminated channel fails every run, so each run is followed up when the settings change
        let (s, log) = mock(|_| (200, json!({ "alerts": [] }))).await;
        crate::seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('yt:UCdead', 'always', 'best')");
        let runs = || log.lock().unwrap().iter().filter(|r| r.contains("/youtubei/v1/browse")).count();
        let task = tokio::spawn(schedule_loop(s.clone()));
        crate::until(|| runs() == 1).await;
        // each PUT of one save, or of a restored backup, says so
        (0..4).for_each(|_| s.changed("settings"));
        crate::until(|| runs() >= 2).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(runs(), 2);
        task.abort();
    }

    #[test]
    fn asks_again_sooner_after_a_failed_import() {
        assert_eq!([0, 1, 2].map(|failed| next_import(failed).as_secs()), [6 * 3600, 600, 1200]);
        // a channel that is gone fails every run: in the end it is asked no more often than the others
        assert_eq!([7, 8, 1000].map(|failed| next_import(failed).as_secs()), [6 * 3600; 3]);
    }

    #[tokio::test]
    async fn records_the_raided_stream_for_channels_that_follow_raids() {
        let (s, _) = mock_app(|req| match req {
            r if r.contains("/helix/users?login=") => {
                let login = req.split("login=").nth(1).unwrap().split(' ').next().unwrap();
                data(json!([user_json("9", login)]))
            }
            r if r.contains("user_login=bob") => data(json!([stream_json("bob", "s9")])),
            r if r.contains("user_login=frank") => data(json!([stream_json("frank", "s8")])),
            _ => data(json!([])),
        })
        .await;
        crate::seed(
            &s,
            r#"INSERT INTO schedules(login, kind, quality) VALUES ('alice', 'always', '720p'), ('dave', 'always', 'best');
                   INSERT INTO channel_rules(login, rules) VALUES ('alice', '{"raids":true}'), ('erin', '{"raids":true}');"#,
        );
        raided(&s, "alice", "bob").await;
        raided(&s, "alice", "carol").await; // not live: nothing to record
        raided(&s, "dave", "frank").await; // dave doesn't follow raids
        raided(&s, "erin", "frank").await; // erin isn't scheduled
        let db = s.db.lock().unwrap();
        let schedules: Vec<(String, String, String, Option<String>)> = db
            .prepare("SELECT login, kind, quality, last_stream_id FROM schedules WHERE login NOT IN ('alice', 'dave')")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(schedules, [("bob".into(), "current".into(), "720p".into(), Some("s9".into()))]);
        // it ranks as alice at the recording limit
        assert_eq!(db.query_row("SELECT raid_of FROM schedules WHERE login = 'bob'", [], |r| r.get::<_, String>(0)).unwrap(), "alice");
        let activity: Vec<String> = crate::rows(&db, "SELECT text FROM activity WHERE kind = 'raid'");
        assert_eq!(activity, ["alice raided bob: recording bob's stream"]);
    }
}
