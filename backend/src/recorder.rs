use crate::{
    Platform, Recording, St, capture, db, display_name,
    finalize::{claim_finalize, close_part, finalize, finish_part, said},
    logs::Logged,
    now,
    services::{self, Capture},
    twitch,
};
use jiff::civil::Date;
use rusqlite::{OptionalExtension, params};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{oneshot, watch},
};

pub(crate) type BoxErr = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, PartialEq)]
pub enum Action {
    Start,
    Done,
    Nothing,
}

/// A stopped "all streams" schedule stays paused until the channel was offline this long.
pub const PAUSE_OFFLINE_SECS: i64 = 5 * 60;

/// What the poller does with one schedule. `once` = current/next schedule, `last` = stream this
/// schedule records, `skip` = stream it must not record (for "all streams": set = paused),
/// `live` = current stream id, `waiting` = its recording waits for the stream to come back (see
/// `capture::finalize_ready`): a current/next schedule isn't done then, and goes on with a new stream.
pub fn decide(once: bool, last: Option<&str>, skip: Option<&str>, live: Option<&str>, recording: bool, waiting: bool) -> Action {
    if recording {
        return Action::Nothing;
    }
    match live {
        Some(id) if skip == Some(id) || (!once && skip.is_some()) => Action::Nothing,
        Some(id) if once && !waiting && last.is_some_and(|l| l != id) => Action::Done,
        Some(_) => Action::Start,
        None if once && !waiting && last.is_some() => Action::Done,
        None => Action::Nothing,
    }
}

/// Whether a schedule wants the stream `id` recorded. Used when stopping or removing, to find the
/// schedules a running recording belongs to: current/next own only the stream they claimed
/// (tick sets `last` before starting), "all streams" owns any stream unless paused.
pub fn wants(once: bool, last: Option<&str>, skip: Option<&str>, id: &str) -> bool {
    match once {
        false => skip.is_none(),
        true => last == Some(id),
    }
}

/// The live stream a schedule looks at: the one it claimed while that is still live, else the newest.
pub fn pick<'a>(live: &'a [twitch::StreamInfo], claimed: Option<&str>) -> Option<&'a twitch::StreamInfo> {
    live.iter().find(|st| Some(st.id.as_str()) == claimed).or_else(|| live.iter().max_by_key(|st| st.live_since().unwrap_or(0)))
}

/// The stretch from the stream's start to the capture's that a recording fetches when "from the start"
/// is on: none for a stream noticed right away, nor for one its service can't give any more.
pub fn head_gap(platform: Platform, from_start: bool, stream_started_at: Option<i64>, now: i64) -> Option<(i64, i64)> {
    let started = stream_started_at.filter(|_| from_start)?;
    let late = now - started;
    (late >= capture::MIN_BACKFILL_SECS && platform.can_fetch_start(late)).then_some((started, now))
}

/// Whether a paused schedule's channel counts as live for `pause_step`. On Twitch any stream does (a
/// restart gets a new id); a YouTube channel only while the stopped video runs, so a 24/7 stream next
/// to it can't hold the pause forever.
pub fn pause_live(per_video: bool, live: &[&str], skip: &str) -> bool {
    if per_video { live.contains(&skip) } else { !live.is_empty() }
}

/// One poll for a paused "all streams" schedule: returns `None` when it may resume, else the new
/// `offline_since` (reset while live, set on the first offline poll).
pub fn pause_step(live: bool, offline_since: Option<i64>, now: i64) -> Option<Option<i64>> {
    match (live, offline_since) {
        (true, _) => Some(None),
        (false, None) => Some(Some(now)),
        (false, Some(t)) if now - t >= PAUSE_OFFLINE_SECS => None,
        (false, since) => Some(since),
    }
}

/// The run-out of a running capture whose title has a word its channel's rules pause for (`word`): when the capture
/// stops, kept from the poll that first saw one (`until`), and for which word; `None` once the title has none.
pub fn run_out(word: Option<&str>, until: Option<i64>, secs: i64, now: i64) -> Option<(i64, String)> {
    Some((until.unwrap_or(now + secs), word?.to_string()))
}

/// How long after a try that got no video a stream takes only a slot nobody else wants. Then it competes again, as it may be
/// fine by now: soon where its recording has video, after an hour where it never had any, since such a stream (for
/// subscribers only, say) costs the capture it outranks a poll's time with each try. Ten polls at least: with polls further
/// apart than the wait, each of them would be a try.
fn no_video_secs(had_video: bool, poll_secs: i64) -> i64 {
    (if had_video { 600 } else { 3600 }).max(10 * poll_secs)
}

/// What a "this stream" or "next stream" schedule counts as when slots are short: above any channel priority.
pub const MANUAL_RANK: i64 = 2;

/// A running capture, for deciding who is stopped when the cap is reached.
pub struct Slot {
    pub rank: i64,
    pub since: i64,
}

/// Which of the `wanting` streams (their ranks) start under `cap`, and which `running` captures are stopped: first
/// those over the cap, which was lowered since they started, then those whose slot a stream takes. Free slots go to the
/// highest rank first, earlier in `wanting` among equals; with none free a stream takes the slot of the lowest-ranked
/// capture, the latest started among equals, only if its own rank is higher. A stopped capture's slot is the stream's:
/// it frees no extra one.
pub fn slots(cap: Option<usize>, running: &[Slot], wanting: &[i64]) -> (Vec<bool>, Vec<usize>) {
    let Some(cap) = cap else { return (vec![true; wanting.len()], Vec::new()) };
    let mut free = cap.saturating_sub(running.len());
    let mut order: Vec<usize> = (0..wanting.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(wanting[i])); // stable
    let mut victims: Vec<usize> = (0..running.len()).collect();
    victims.sort_by_key(|&i| (std::cmp::Reverse(running[i].rank), running[i].since)); // the best victim last
    let mut stops = victims.split_off(cap.min(running.len()));
    let mut starts = vec![false; wanting.len()];
    for i in order {
        if free > 0 {
            free -= 1;
        } else if victims.last().is_some_and(|&v| running[v].rank < wanting[i]) {
            stops.push(victims.pop().unwrap());
        } else {
            break; // the rest rank no higher
        }
        starts[i] = true;
    }
    (starts, stops)
}

/// `slots`, where the streams marked `free_only` take only a free slot that none of the others wants, never a running
/// capture's: one that got no video a moment ago may well fail again, and would stop a healthy capture every poll, or keep
/// the one it stopped from going on.
pub fn slots_sparing(cap: Option<usize>, running: &[Slot], wanting: &[i64], free_only: &[bool]) -> (Vec<bool>, Vec<usize>) {
    let Some(cap) = cap else { return slots(None, running, wanting) };
    let mut starts = vec![false; wanting.len()];
    let mut hand_out = |cap: usize, running: &[Slot], spare: bool| {
        let turn: Vec<usize> = (0..wanting.len()).filter(|&i| free_only[i] == spare).collect();
        let (took, stops) = slots(Some(cap), running, &turn.iter().map(|&i| wanting[i]).collect::<Vec<_>>());
        let used = took.iter().filter(|took| **took).count();
        turn.into_iter().zip(took).for_each(|(i, took)| starts[i] = took);
        (used, stops)
    };
    let (used, stops) = hand_out(cap, running, false);
    hand_out((cap + stops.len()).saturating_sub(running.len() + used), &[], true);
    (starts, stops)
}

pub fn poll_interval(s: &St) -> u64 {
    s.setting("poll_interval_secs").and_then(|v| v.parse().ok()).unwrap_or(60)
}

/// How many streams record at once at most; none without a limit.
pub fn max_recordings(s: &St) -> Option<usize> {
    s.setting("max_recordings").and_then(|v| v.parse().ok()).filter(|&n| n > 0)
}

/// How fast downloads from VODs may go, in megabytes a second; none without a limit.
pub fn download_rate_mb(s: &St) -> Option<f64> {
    s.setting("download_rate_mb").and_then(|v| v.parse().ok()).filter(|&mb: &f64| mb > 0.0)
}

/// `download_rate_mb` in bytes a second; at least 1, so a tiny limit never reads as none.
pub fn download_rate(s: &St) -> Option<u64> {
    download_rate_mb(s).map(|mb| ((mb * 1e6).round() as u64).max(1))
}

/// Which channels' platforms a poll asks. The others are unknown to it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    All,
    AllButKick,
    /// Beside a poll of the others, and when that one began: `sites::polled` goes by the answers of both.
    Kick(Instant),
}

impl Part {
    fn asks(self, login: &str) -> bool {
        match self {
            Part::All => true,
            Part::AllButKick => Platform::of(login) != Platform::Kick,
            Part::Kick(_) => Platform::of(login) == Platform::Kick,
        }
    }
}

pub async fn poll_loop(s: St) {
    let (due, kick) = watch::channel(Instant::now());
    tokio::spawn(kick_loop(s.clone(), kick));
    loop {
        let started = tokio::time::Instant::now();
        // who gets one of a limited number of slots takes every platform's answers
        let part = if max_recordings(&s).is_some() {
            Part::All
        } else {
            due.send_replace(started.into_std());
            Part::AllButKick
        };
        if let Err(e) = tick_part(&s, None, part).await {
            warn!("poll: {e}");
        }
        tokio::select! {
            _ = tokio::time::sleep_until(started + Duration::from_secs(poll_interval(&s))) => {}
            // a wake while the tick ran is kept, so the next tick follows at once
            _ = s.wake.notified() => {}
        }
    }
}

/// Polls Kick's channels each time a poll of the others begins, beside it: Kick is asked for one channel after the other,
/// which takes a while for many. Polls that begin during a round make one more right after it, not one each.
async fn kick_loop(s: St, mut due: watch::Receiver<Instant>) {
    while due.changed().await.is_ok() {
        let began = *due.borrow_and_update();
        if let Err(e) = tick_part(&s, None, Part::Kick(began)).await {
            warn!("poll: Kick: {e}");
        }
    }
}

/// One poll of Kick or the other sites.
#[derive(Default)]
pub struct Status {
    pub live: HashMap<String, Vec<twitch::StreamInfo>>,
    /// Channels that couldn't be checked or weren't found, or that are on but can't be recorded: nothing about them
    /// is decided this tick, so a stream that is held for a while leaves a gap in the recording instead of ending it.
    pub unknown: HashSet<String>,
}

/// Whether a Kick channel that has been answered as not found for `missing`, or a site whose judge has
/// failed that long, counts as offline from then on: longer than a recording waits for its stream (`wait` seconds), so
/// never at the first answer, and not while a capture still gets the stream. Deleted, renamed or (on Kick) banned, or
/// offline in words Tapedeck doesn't know (the tools have too many), it would be unknown for good: its recording never
/// saved, a site's next broadcast going on in it, its schedules never done. A wrong answer that lasts as long ends a
/// `current` or `next` schedule early.
pub fn gone(missing: Duration, wait: i64, capturing: bool) -> bool {
    !capturing && missing > Duration::from_secs(wait.max(0) as u64)
}

/// Since when each channel has been answered as not found at every poll; a restart of Tapedeck counts anew.
#[derive(Default)]
pub struct Missing(pub Mutex<HashMap<String, Instant>>);

impl Missing {
    /// Notes what a poll learned of `key`, and says whether the channel counts as offline by now (`gone`). Only a clear
    /// `not_found` counts: any other answer, none, or a poll that didn't ask starts over. Logs when it begins, not each
    /// poll after.
    pub fn note(&self, s: &St, key: &str, not_found: bool) -> bool {
        if !not_found {
            self.0.lock().unwrap().remove(key);
            return false;
        }
        let since = *self.0.lock().unwrap().entry(key.to_string()).or_insert_with(|| {
            warn!("{key}: not found");
            Instant::now()
        });
        let capturing = s.recordings.lock().unwrap().values().any(|r| r.login == key);
        gone(since.elapsed(), resume_wait(s, key), capturing)
    }
}

/// Checks one channel right away, beside the regular poll: a channel added while it's live starts at once
/// instead of after a poll that may be busy with every Kick channel. While the recording limit holds anything back,
/// it only wakes the poll loop and returns: a slot freed since the last poll may be another channel's, which one
/// channel's tick can't see, and any number of checks before the poll runs make one poll of every channel.
pub async fn check(s: &St, login: &str) {
    if max_recordings(s).is_some() && anything_held(s) {
        s.wake.notify_one();
        return;
    }
    if let Err(e) = tick(s, Some(login)).await {
        warn!("poll {login}: {e}");
    }
}

/// Whether the recording limit holds a stream or an open recording back.
fn anything_held(s: &St) -> bool {
    if !s.limited.lock().unwrap().is_empty() {
        return true;
    }
    let held = "SELECT EXISTS(SELECT 1 FROM history WHERE status = 'recording' AND limited_at IS NOT NULL)";
    s.db.lock().unwrap().query_row(held, [], |r| r.get(0)).unwrap_or(false)
}

/// `(login, history id, stream id)` of the running captures, of one channel or all.
fn captures(s: &St, only: Option<&str>) -> Vec<(String, i64, String)> {
    let recordings = s.recordings.lock().unwrap();
    recordings
        .values()
        .filter(|r| only.is_none_or(|l| r.login == l))
        .map(|r| (r.login.clone(), r.history_id, r.stream_id.clone()))
        .collect()
}

/// One poll of all channels, or of `only` one.
pub(crate) async fn tick(s: &St, only: Option<&str>) -> Result<(), BoxErr> {
    tick_part(s, only, Part::All).await
}

pub(crate) async fn tick_part(s: &St, only: Option<&str>, part: Part) -> Result<(), BoxErr> {
    let schedules = db::schedules(&s.db.lock().unwrap(), only)?;
    let unfinished = unfinished(s, only)?;
    if !schedules.iter().map(|sch| &sch.login).chain(unfinished.iter().map(|u| &u.1)).any(|login| part.asks(login)) {
        if only.is_none() && !matches!(part, Part::Kick(_)) {
            note_errors(s, Default::default());
        }
        return Ok(());
    }
    let mut polled = poll_platforms(s, only, part, &schedules, &unfinished).await;
    // while this waited for the platforms, the other poll may have started a capture and someone changed a schedule
    let _turn = s.deciding.lock().unwrap();
    let k = Known::read(s, only)?;
    // The answers fit the schedules that were asked for: one added since, or for another stream, may be for a stream that
    // isn't in them though it is on.
    let changed = k.schedules.iter().filter(|sch| !schedules.iter().any(|asked| asked.same_streams(sch)));
    polled.unknown.extend(changed.map(|sch| sch.login.clone()));
    act_on(s, only, k, &polled)?;
    Ok(())
}

/// What the platforms answered one tick.
#[derive(Default)]
struct Polled {
    /// A channel's live streams; Twitch has at most one.
    live: HashMap<String, Vec<twitch::StreamInfo>>,
    /// The scheduled YouTube videos.
    upcoming: HashSet<String>,
    /// The channels whose platform didn't answer or wasn't asked (`Part`), or whose schedules changed meanwhile (`tick`):
    /// unknown this tick, not offline, and nothing about them is decided. Those whose service isn't installed are here too, though
    /// their recordings are saved (`to_join`).
    unknown: HashSet<String>,
}

impl Polled {
    fn streams(&self, login: &str) -> &[twitch::StreamInfo] {
        self.live.get(login).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Keeps why a poll of all channels couldn't check a platform's; the pages that say so hear of a change.
fn note_errors(s: &St, errors: crate::PollErrors) {
    let before = std::mem::replace(&mut *s.poll_errors.lock().unwrap(), errors.clone());
    if before != errors {
        s.changed("settings");
    }
}

async fn poll_platforms(s: &St, only: Option<&str>, part: Part, schedules: &[db::Schedule], unfinished: &[Unfinished]) -> Polled {
    let mut logins: Vec<String> = schedules.iter().map(|sch| sch.login.clone()).chain(unfinished.iter().map(|u| u.1.clone())).collect();
    logins.sort();
    logins.dedup();
    let not_asked: Vec<String> = logins.extract_if(.., |login| !part.asks(login)).collect();
    let of = |platform| logins.iter().filter(|l| Platform::of(l) == platform).cloned().collect::<Vec<String>>();
    let (twitch_logins, youtube_keys, kick_keys, other_keys) =
        (of(Platform::Twitch), of(Platform::YouTube), of(Platform::Kick), of(Platform::Other));
    let running = captures(s, only);
    let began = if let Part::Kick(began) = part { began } else { Instant::now() };
    let mut live: HashMap<String, Vec<twitch::StreamInfo>> = HashMap::new();
    let mut unknown: HashSet<String> = HashSet::new();
    // videos YouTube's /live address may not lead to: claimed, unfinished or being captured
    let known: Vec<(String, String)> = schedules
        .iter()
        .flat_map(|sch| [&sch.last, &sch.skip].into_iter().flatten().map(|id| (sch.login.clone(), id.clone())))
        .chain(unfinished.iter().map(|u| (u.1.clone(), u.2.clone())))
        .chain(running.iter().map(|r| (r.0.clone(), r.2.clone())))
        .filter(|(key, _)| Platform::of(key) == Platform::YouTube)
        .collect();
    let asked_twitch = async {
        if twitch_logins.is_empty() {
            return None;
        }
        Some(twitch::live_streams(s, &twitch_logins).await)
    };
    let asked_youtube = async {
        if youtube_keys.is_empty() {
            return None;
        }
        Some(crate::youtube::status(s, &youtube_keys, &known).await)
    };
    let asked_kick = async {
        if kick_keys.is_empty() {
            return None;
        }
        // one round at a time, also when a recording limit is set while Kick is polled on its own
        let _round = if only.is_none() { Some(s.kick.round.lock().await) } else { None };
        Some(crate::kick::status(s, &kick_keys).await)
    };
    // all of them at the same time: a platform that answers slowly then holds up nothing but the tick's end
    let (twitch_live, youtube, kick) = tokio::join!(asked_twitch, asked_youtube, asked_kick);
    let mut errors = crate::PollErrors::default();
    match twitch_live {
        Some(Ok(mut twitch_live)) => {
            crate::twitch::eventsub::merge_pending(&mut twitch_live, &mut s.pending_live.lock().unwrap(), now());
            live.extend(twitch_live.into_iter().map(|(login, st)| (login, vec![st])));
        }
        Some(Err(e)) => {
            warn!("poll: Twitch: {e}");
            errors.twitch = Some(e);
            unknown.extend(twitch_logins);
        }
        None => {}
    }
    let mut upcoming = HashSet::new();
    if let Some(status) = youtube {
        members_warnings(s, schedules, &status.members);
        errors.youtube = status.error;
        live.extend(status.live);
        upcoming = status.upcoming;
        unknown.extend(status.failed);
    }
    if let Some(status) = kick {
        live.extend(status.live);
        unknown.extend(status.unknown);
    }
    // one channel's check says nothing about the others, nor does Kick's, which keeps its own
    if only.is_none() && !matches!(part, Part::Kick(_)) {
        note_errors(s, errors);
    }
    // nobody to ask, so nothing is decided about their schedules; their recordings are saved (`to_join`)
    unknown.extend(logins.iter().filter(|l| matches!(Platform::of(l), Platform::Missing(_))).cloned());
    // an extension's answers, and Kick's where it is polled beside this
    let mut later = part == Part::AllButKick && !not_asked.is_empty();
    for program in s.extensions.all() {
        let keys = of(Platform::Extension(program.manifest));
        if !keys.is_empty() {
            later = true;
            let status = services::extension::status(s, &program, &keys, only.is_none().then_some(began));
            live.extend(status.live);
            unknown.extend(status.unknown);
        }
    }
    // whether those platforms answered tells a site that is down from Tapedeck's own connection being down
    if only.is_none() {
        crate::sites::polled(s, began, later);
    }
    if !other_keys.is_empty() {
        let status = crate::sites::status(s, &other_keys);
        live.extend(status.live);
        unknown.extend(status.unknown);
    }
    unknown.extend(not_asked);
    Polled { live, upcoming, unknown }
}

/// What a tick goes by besides the platforms' answers: its rows, the running captures and each channel's rules, read once
/// under `AppState::deciding`, so that pure functions decide on them.
struct Known {
    now: i64,
    local: jiff::ZonedDateTime,
    limit: Option<usize>,
    /// The schedules of the channels the tick looks at.
    schedules: Vec<db::Schedule>,
    unfinished: Vec<Unfinished>,
    /// `(login, history id, stream id)` of the running captures of the channels the tick looks at.
    running: Vec<(String, i64, String)>,
    /// When the stream of each unfinished recording was last seen (`last_seen`), read once this tick noted the streams
    /// (`note_streams`).
    seen: HashMap<i64, i64>,
    /// When each stream the limit holds back was last held back (`AppState::limited`).
    limited: HashMap<(String, String), i64>,
    /// The rules of every channel the tick looks at, captures, or ranks a raid as.
    rules: HashMap<String, crate::channels::Rules>,
    /// The days on which the channels whose plan follows their announcements announced a stream.
    announced: HashMap<String, Vec<Date>>,
    /// With a recording limit, every schedule, whichever channel the tick looks at: they rank the running captures.
    all: Vec<db::Schedule>,
}

impl Known {
    fn read(s: &St, only: Option<&str>) -> rusqlite::Result<Known> {
        let limit = max_recordings(s);
        let unfinished = unfinished(s, only)?;
        // all of them: any capture can lose its slot to this tick's streams; only `start` adds one, under `deciding`
        let captures = captures(s, None);
        let db = s.db.lock().unwrap();
        let schedules = db::schedules(&db, only)?;
        let all = if limit.is_some() { db::schedules(&db, None)? } else { Vec::new() };
        let mut logins: HashSet<&str> = captures.iter().map(|r| r.0.as_str()).chain(unfinished.iter().map(|u| u.1.as_str())).collect();
        for sch in schedules.iter().chain(&all) {
            logins.extend(std::iter::once(sch.login.as_str()).chain(sch.raid_of.as_deref()));
        }
        let rules = logins.into_iter().map(|login| (login.to_string(), crate::channels::rules(&db, login))).collect();
        let (first, last) = (Date::MIN, Date::MAX);
        let announced = schedules
            .iter()
            .filter(|sch| sch.plan.as_ref().is_some_and(|p| p.announced))
            .map(|sch| (sch.login.clone(), crate::channels::announced_days(&db, &sch.login, first, last)))
            .collect();
        drop(db);
        let running = captures.into_iter().filter(|r| only.is_none_or(|l| r.0 == l)).collect();
        let (seen, limited) = (HashMap::new(), s.limited.lock().unwrap().clone());
        Ok(Known { now: now(), local: crate::local(now()), limit, schedules, unfinished, running, seen, limited, rules, announced, all })
    }

    fn rules(&self, login: &str) -> &crate::channels::Rules {
        &self.rules[login]
    }

    /// Whether the channel's `stream` is being captured: by any of the channel's captures where they follow whatever it
    /// streams, by the one of that video where a recording is one (`Platform::one_video`).
    fn recording(&self, login: &str, stream: Option<&twitch::StreamInfo>) -> bool {
        if Platform::of(login).one_video() {
            stream.is_some_and(|st| self.running.iter().any(|r| r.0 == login && r.2 == st.id))
        } else {
            self.running.iter().any(|r| r.0 == login)
        }
    }

    /// Whether a recording of the channel waits for its stream to come back (`decide`): within the resume wait from its
    /// last end (`last_end!`), or from when its stream was last seen.
    fn waiting(&self, login: &str) -> bool {
        let wait_from = |u: &Unfinished| u.3.max(self.seen.get(&u.0).copied());
        let wait = self.rules(login).resume_secs();
        self.unfinished.iter().any(|u| u.1 == login && wait_from(u).is_some_and(|end| self.now - end < wait))
            && !self.running.iter().any(|r| r.0 == login)
    }

    /// What a schedule ranks as when the recording limit is reached: a raid's as the channel that raided.
    fn rank(&self, sch: &db::Schedule) -> i64 {
        match (sch.once(), &sch.raid_of) {
            (true, Some(from)) => self.rules(from).rank(),
            (true, None) => MANUAL_RANK,
            (false, _) => self.rules(&sch.login).rank(),
        }
    }

    /// What a running capture ranks as: the highest of the schedules that want its stream, or its channel when none does.
    fn capture_rank(&self, login: &str, stream_id: &str) -> i64 {
        let wanting = self.all.iter().filter(|sch| sch.login == login && sch.wants(stream_id));
        wanting.map(|sch| self.rank(sch)).max().unwrap_or_else(|| self.rules(login).rank())
    }

    /// Whether a planned schedule's plan has today, or the day `stream` began on when it is first seen after midnight.
    fn planned(&self, sch: &db::Schedule, stream: &twitch::StreamInfo) -> bool {
        let announced = self.announced.get(&sch.login).map_or(&[][..], Vec::as_slice);
        sch.plan.as_ref().is_some_and(|p| crate::channels::plan_has(p, announced, &stream.started_at, &self.local))
    }
}

/// What a tick does with one schedule.
#[derive(Debug, PartialEq)]
enum Step<'a> {
    /// It is paused; whether its channel counts as live (`update_pause`).
    Paused(bool),
    /// Its recording waiting to go on (the history id) has a word in the title that the channel's rules pause for.
    HoldPaused(i64, &'a str),
    Start(&'a twitch::StreamInfo),
    Done,
    Nothing,
}

/// Decides on one schedule whose channel's platform answered: `decide`, after the plan's days and the channel's rules.
fn step<'a>(sch: &db::Schedule, k: &'a Known, p: &'a Polled) -> Step<'a> {
    let streams = p.streams(&sch.login);
    let stream = pick(streams, sch.last.as_deref());
    if sch.paused() {
        let live_ids: Vec<&str> = streams.iter().map(|st| st.id.as_str()).collect();
        return Step::Paused(pause_live(Platform::of(&sch.login).one_video(), &live_ids, sch.skip.as_deref().unwrap_or_default()));
    }
    // a link to a scheduled YouTube stream: "this stream" waits for it to start
    if sch.once() && sch.last.as_ref().is_some_and(|id| p.upcoming.contains(id)) {
        return Step::Nothing;
    }
    // The plan's days and the channel's rules decide whether an every-stream or planned schedule starts a stream (an
    // explicit "this/next stream" always does; a planned recording runs on past midnight). Its recording whose
    // capture ended goes on: only a word in the title that the rules pause for holds it back.
    if let Some(stream) = stream.filter(|st| !sch.once() && !k.recording(&sch.login, Some(st))) {
        let rules = k.rules(&sch.login);
        if let Some(u) = k.unfinished.iter().find(|u| u.1 == sch.login && u.2 == stream.id) {
            let word = crate::channels::pausing_word(rules, &stream.title).filter(|_| pausable(&k.schedules, &sch.login, &stream.id));
            if let Some(word) = word {
                return Step::HoldPaused(u.0, word);
            }
        } else if (sch.kind == "planned" && !k.planned(sch, stream))
            || (!rules.exclude.is_empty() && untitled_yet(&sch.login, stream))
            || !crate::channels::allows(rules, &stream.game_name, &stream.title, crate::channels::start_hour(&stream.started_at, &k.local))
        {
            return Step::Nothing;
        }
    }
    // a "this stream" held back since it began has no recording that would wait for it: a poll without it doesn't end it yet
    let held = sch.last.clone().and_then(|id| k.limited.get(&(sch.login.clone(), id)));
    if stream.is_none() && held.is_some_and(|seen| k.now - seen < k.rules(&sch.login).resume_secs()) {
        return Step::Nothing;
    }
    let live_id = stream.map(|st| st.id.as_str());
    let recording = k.recording(&sch.login, stream);
    match (decide(sch.once(), sch.last.as_deref(), sch.skip.as_deref(), live_id, recording, k.waiting(&sch.login)), stream) {
        (Action::Start, Some(stream)) => Step::Start(stream),
        (Action::Done, _) => Step::Done,
        _ => Step::Nothing,
    }
}

/// Whether a Twitch stream is one EventSub announced and Helix doesn't list yet, which always names a language: its title
/// isn't known, so skip words wait for the poll that has it, as categories do (`channels::allows`).
fn untitled_yet(login: &str, stream: &twitch::StreamInfo) -> bool {
    Platform::of(login) == Platform::Twitch && stream.title.is_empty() && stream.language.is_empty()
}

/// The streams that schedules' `Step::Start`s want, each once with every schedule that wants it, in their order, ranked
/// as the highest of them.
fn wanting<'a>(k: &Known, starts: Vec<(&'a db::Schedule, &'a twitch::StreamInfo)>) -> Vec<Wanting<'a>> {
    let mut wanting: Vec<Wanting> = Vec::new();
    for (sch, stream) in starts {
        let rank = k.rank(sch);
        match wanting.iter_mut().find(|w| w.schedules[0].login == sch.login && w.stream.id == stream.id) {
            Some(w) => {
                w.schedules.push(sch);
                w.rank = w.rank.max(rank);
            }
            None => wanting.push(Wanting { schedules: vec![sch], stream, rank, no_video: false }),
        }
    }
    wanting
}

/// `(login, history id, stream id)` of the recordings whose stream a tick notes while it is on: the running ones, and
/// those waiting between parts that a schedule still wants, so their gap shows the viewers (one no schedule wants any
/// more is saved this tick).
fn noted(k: &Known) -> Vec<(&str, i64, &str)> {
    let between_parts = k
        .unfinished
        .iter()
        .filter(|u| !k.running.iter().any(|r| r.1 == u.0) && k.schedules.iter().any(|sch| sch.login == u.1 && sch.wants(&u.2)))
        .map(|u| (u.1.as_str(), u.0, u.2.as_str()));
    k.running.iter().map(|r| (r.0.as_str(), r.1, r.2.as_str())).chain(between_parts).collect()
}

/// The recordings whose capture isn't `running` that are joined into their MP4 `now`: their stream is over
/// (`capture::finalize_ready`). One whose channel `started` a stream this tick may just have gone on with it.
fn to_join(k: &Known, p: &Polled, running: &HashSet<i64>, started: &HashSet<(String, String)>, now: i64) -> Vec<i64> {
    let pending = k.unfinished.iter().filter(|u| !running.contains(&u.0) && !started.iter().any(|st| st.0 == u.1));
    pending
        .filter(|(id, login, stream_id, last_end)| {
            let wanted = k.schedules.iter().any(|sch| &sch.login == login && sch.wants(stream_id));
            let live_ids: Vec<&str> = p.streams(login).iter().map(|st| st.id.as_str()).collect();
            // a channel that couldn't be checked isn't offline: its recording waits, unless no schedule wants it any more; one
            // whose service isn't installed won't be checked, so it isn't waited for longer than for a stream
            let answered = !p.unknown.contains(login) || matches!(Platform::of(login), Platform::Missing(_));
            let live_ids = answered.then_some(live_ids.as_slice());
            let last_end = (*last_end).max(k.seen.get(id).copied());
            capture::finalize_ready(live_ids, stream_id, wanted, last_end, now, k.rules(login).resume_secs())
        })
        .map(|u| u.0)
        .collect()
}

/// Carries out one poll, under `AppState::deciding`: notes what running and waiting recordings show, starts, finishes and
/// resumes schedules, and joins the recordings whose stream is over.
fn act_on(s: &St, only: Option<&str>, mut k: Known, p: &Polled) -> rusqlite::Result<()> {
    note_streams(s, &k, p)?;
    // after noting: a recording whose stream is on waits from now
    k.seen = last_seen(&s.db.lock().unwrap())?;
    let k = &k;
    pause_for_titles(s, k, p)?;
    let mut starts = Vec::new();
    for sch in k.schedules.iter().filter(|sch| !p.unknown.contains(&sch.login)) {
        match step(sch, k, p) {
            Step::Paused(live) => update_pause(s, sch, live)?,
            Step::HoldPaused(history_id, word) => hold_paused(s, history_id, &sch.login, &sch.display_name, word)?,
            Step::Start(stream) => starts.push((sch, stream)),
            Step::Done => end_schedule(s, sch)?,
            Step::Nothing => {}
        }
    }
    let started = start_within_limit(s, wanting(k, starts), k, |login| disk_full(s, login))?;
    // a held stream that is over waits for no slot (after the `Done`s above, which ask whether theirs was held)
    s.limited.lock().unwrap().retain(|(login, id), seen| {
        only.is_some_and(|l| l != login)
            || p.unknown.contains(login)
            || p.streams(login).iter().any(|st| &st.id == id)
            || k.rules.get(login).is_some_and(|rules| k.now - *seen < rules.resume_secs())
    });
    let running: HashSet<i64> = s.recordings.lock().unwrap().keys().copied().collect();
    for id in to_join(k, p, &running, &started, now()) {
        limited_tail(&s.db.lock().unwrap(), id)?;
        if claim_finalize(s, id) {
            let s = s.clone();
            tokio::spawn(async move { finalize(&s, id).await });
        }
    }
    Ok(())
}

/// Notes the stream of each recording in `noted` that is on: its viewers, and its title where it started without one.
fn note_streams(s: &St, k: &Known, p: &Polled) -> rusqlite::Result<()> {
    let mut changed = false;
    {
        let db = s.db.lock().unwrap();
        // one commit for all of them: each waits for the disk, with the database locked
        let tx = db.unchecked_transaction()?;
        for (login, history_id, stream_id) in noted(k) {
            if let Some(stream) = p.streams(login).iter().find(|st| st.id == stream_id) {
                record_event(&tx, history_id, stream)?;
                changed = true;
                // a recording started on an EventSub announcement gets its title once Helix lists it, one started with its
                // service's placeholder once there is a real one
                tx.execute(
                    "UPDATE history SET title = ?2
                     WHERE id = ?1 AND (COALESCE(title, '') = '' OR title = ?3 COLLATE NOCASE) AND ?2 != ''",
                    params![history_id, stream.title, Platform::of(login).placeholder_title(login)],
                )?;
            }
        }
        tx.commit()?;
    }
    if changed {
        s.changed("recordings");
        s.changed("history");
    }
    Ok(())
}

/// Removes a "this/next stream" schedule whose stream is over. Adding one again doesn't wait for `AppState::deciding`, so the
/// delete only applies to a row that is still what was decided on.
fn end_schedule(s: &St, sch: &db::Schedule) -> rusqlite::Result<()> {
    let delete = "DELETE FROM schedules WHERE login = ?1 AND kind = ?2 AND last_stream_id IS ?3";
    let done = s.db.lock().unwrap().execute(delete, params![sch.login, sch.kind, sch.last])?;
    if done == 0 {
        return Ok(());
    }
    info!("[{}] '{}' schedule finished", sch.login, sch.kind);
    let ended = sch.last.clone().map(|id| (sch.login.clone(), id));
    let held = ended.is_some_and(|ended| s.limited.lock().unwrap().remove(&ended).is_some());
    let recorded: bool = s.db.lock().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE login = ?1 AND stream_id IS ?2)",
        params![sch.login, sch.last],
        |r| r.get(0),
    )?;
    let name = &sch.display_name;
    let text = match (recorded, held) {
        (true, _) if sch.kind == "current" => format!("{name}: current stream recorded, schedule removed"),
        (true, _) => format!("{name}: next stream recorded, schedule removed"),
        (false, true) => format!("{name}: the stream ended before a recording slot was free, schedule removed"),
        // its disk was full the whole time, or a scheduled video never went live
        (false, false) => format!("{name}: the stream ended without a recording, schedule removed"),
    };
    s.activity("schedule_done", &sch.login, None, text);
    s.changed("schedules");
    Ok(())
}

/// A stream schedules decided to start this tick: those schedules in their order, and the highest rank among them.
struct Wanting<'a> {
    schedules: Vec<&'a db::Schedule>,
    stream: &'a twitch::StreamInfo,
    rank: i64,
    /// It goes on with a recording that got no video when it was last tried, not long ago (`no_video_secs`).
    no_video: bool,
}

/// Starts the streams the recording limit has room for, stopping lower-ranked captures for them and those over the limit
/// (see `slots_sparing`), and holds the others back; a stream whose disk is `full` takes no slot. Returns `(login, stream
/// id)` of the streams started. Without a limit every stream starts, in the order the schedules wanted them.
fn start_within_limit(
    s: &St,
    wanting: Vec<Wanting>,
    k: &Known,
    full: impl Fn(&str) -> bool,
) -> rusqlite::Result<HashSet<(String, String)>> {
    let wanting = with_room(s, wanting, full);
    let limit = k.limit;
    let (wanting, (ids, running)) = match limit {
        Some(_) => (holders_first(s, wanting, k)?, running_slots(s, k)),
        None => (wanting, Default::default()),
    };
    let over = limit.map_or(0, |limit| running.len().saturating_sub(limit));
    let ranks: Vec<i64> = wanting.iter().map(|w| w.rank).collect();
    let (starts, stops) = slots_sparing(limit, &running, &ranks, &wanting.iter().map(|w| w.no_video).collect::<Vec<_>>());
    // A stream that takes a stopped capture's slot and then can't claim or start leaves that slot empty this tick: the
    // stopped recording can go on next tick, after a `limit` gap.
    for (n, &i) in stops.iter().enumerate() {
        stop_for_limit(s, ids[i], limit.filter(|_| n < over))?;
    }
    let mut started = HashSet::new();
    for (w, go) in wanting.iter().zip(starts) {
        if let (false, Some(limit)) = (go, limit) {
            hold_back(s, w, limit, k)?;
            continue;
        }
        for sch in &w.schedules {
            // Only a row that is still what was decided on, as in `end_schedule`; and another site's stream may have turned
            // out over since this tick polled it (`sites::end_if_finished`).
            let claimed = s.db.lock().unwrap().execute(
                "UPDATE schedules SET last_stream_id = ?3 WHERE login = ?1 AND kind = ?2
                 AND last_stream_id IS ?4 AND skip_stream_id IS ?5
                 AND NOT EXISTS(SELECT 1 FROM sites WHERE login = ?1 AND live_id = ?3 AND live_over = 1)",
                params![sch.login, sch.kind, w.stream.id, sch.last, sch.skip],
            )?;
            // ponytail: first schedule's quality wins (current, next, always, planned) if several start the same stream
            if claimed > 0 && started.insert((sch.login.clone(), w.stream.id.clone())) {
                s.limited.lock().unwrap().remove(&(sch.login.clone(), w.stream.id.clone()));
                start(s, &sch.login, &sch.quality, w.stream, k.rules(&sch.login));
            }
        }
    }
    Ok(started)
}

/// `wanting` without the streams whose disk is too full to record on, before any of them takes a slot, stops a capture
/// for it or claims its schedule: a "next stream" goes to the first one there is room for.
fn with_room<'a>(s: &St, wanting: Vec<Wanting<'a>>, full: impl Fn(&str) -> bool) -> Vec<Wanting<'a>> {
    let (refused, room): (Vec<_>, Vec<_>) = wanting.into_iter().partition(|w| full(&w.schedules[0].login));
    for w in refused {
        let login = &w.schedules[0].login;
        disk_warning(s, login, &format!("{}: not recording, the disk is almost full", display_name(login, &w.stream.user_name)));
    }
    room
}

/// `wanting` with, among equal ranks, the streams that held a slot first: those resuming a recording whose capture ended
/// on its own (a stall, a restart of Tapedeck), then those the limit held back, the longest held first, then new ones (a
/// stream held back since it began is one, however long it waited). Otherwise a free slot would go by the channels' order,
/// and a capture that ended would lose its slot to a stream that was never recorded. Marks those whose last try, before any
/// hold, got no video less than `no_video_secs` ago (`Wanting::no_video`).
fn holders_first<'a>(s: &St, wanting: Vec<Wanting<'a>>, k: &Known) -> rusqlite::Result<Vec<Wanting<'a>>> {
    // a part that got no video was dropped, and the gap before it runs on past the last part (`finalize::close_part`);
    // the only part isn't dropped, so its folder tells, or that it ended as it began (its capture couldn't start).
    // held back since, when its dropped restart ended, its last part's folder, start and end
    type Resuming = (Option<i64>, Option<i64>, Option<String>, Option<i64>, Option<i64>);
    let resuming: Vec<Option<Resuming>> = {
        let db = s.db.lock().unwrap();
        let mut resuming = Vec::new();
        for w in &wanting {
            resuming.push(match resumed(k, &w.schedules[0].login, &w.stream.id) {
                None => None,
                Some(u) => Some(db.query_row(
                    "SELECT limited_at,
                            CASE WHEN paused_for IS NULL THEN (SELECT MAX(g.to_at) FROM gaps g WHERE g.history_id = h.id AND g.filled = 0
                                AND g.to_at > (SELECT MAX(ended_at) FROM recording_parts p WHERE p.history_id = h.id AND from_vod = 0)) END,
                            p.dir, p.started_at, p.ended_at
                     FROM history h LEFT JOIN recording_parts p ON p.history_id = h.id AND p.idx =
                         (SELECT MAX(idx) FROM recording_parts WHERE history_id = h.id AND from_vod = 0)
                     WHERE h.id = ?1",
                    [u.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?),
            });
        }
        resuming
    };
    let poll_secs = poll_interval(s) as i64;
    // the folders are read without the database locked, and only where it matters: a network share can be slow
    let mut keyed: Vec<_> = wanting
        .into_iter()
        .zip(resuming)
        .map(|(mut w, resuming)| {
            let key = match resuming {
                None => (2, 0),
                Some((limited, dropped, dir, started, ended)) => {
                    // only what failed before the hold: the limit may have stopped a capture before its first segment
                    let failed = |at: Option<i64>, had_video| {
                        at.is_some_and(|at| k.now - at < no_video_secs(had_video, poll_secs) && limited.is_none_or(|since| at < since))
                    };
                    // its last part tells for all of them: one without video stays only while there is no other
                    let never = || started == ended || dir.is_some_and(|dir| !capture::has_video(Path::new(&dir)));
                    w.no_video = failed(dropped, true) || ((failed(dropped, false) || failed(ended, false)) && never());
                    limited.map_or((0, 0), |since| (1, since))
                }
            };
            (key, w)
        })
        .collect();
    keyed.sort_by_key(|(key, _)| *key); // stable: the schedules' order among equals
    Ok(keyed.into_iter().map(|(_, w)| w).collect())
}

/// The unfinished recording a start of `login`'s `stream_id` goes on with, as `open_recording` picks it: this stream's,
/// else, where a channel's recording follows it, one that last ended within the resume wait.
fn resumed<'k>(k: &'k Known, login: &str, stream_id: &str) -> Option<&'k Unfinished> {
    let wait = k.rules(login).resume_secs();
    let ours = k.unfinished.iter().filter(|u| u.1 == login);
    ours.clone()
        .find(|u| u.2 == stream_id)
        .or_else(|| ours.clone().find(|u| !Platform::of(login).one_video() && u.3.is_some_and(|end| k.now - end <= wait)))
}

/// The history ids and slots of every running capture, whichever channel this tick looks at (`Known::capture_rank`). One
/// already being stopped (a title pause, the limit) has given up its slot.
fn running_slots(s: &St, k: &Known) -> (Vec<i64>, Vec<Slot>) {
    let recordings = s.recordings.lock().unwrap();
    let running = recordings.values().filter(|r| r.kill.is_some());
    running.map(|r| (r.history_id, Slot { rank: k.capture_rank(&r.login, &r.stream_id), since: r.started_at })).unzip()
}

/// Ends a capture whose slot a higher-ranked stream takes, or one over the limit (`over`: which). Its recording stays open,
/// held back, and goes on when a slot is free again; Activity hears of it once per stream.
fn stop_for_limit(s: &St, history_id: i64, over: Option<usize>) -> rusqlite::Result<()> {
    let Some((login, stream_id, name)) =
        s.recordings.lock().unwrap().get(&history_id).map(|r| (r.login.clone(), r.stream_id.clone(), r.display_name.clone()))
    else {
        return Ok(());
    };
    // marked first: a capture that ends finalizes its recording unless it is held back; and if marking fails, the capture
    // keeps its sender, so it still counts and can still be stopped
    s.db.lock().unwrap().execute("UPDATE history SET limited_at = ?2 WHERE id = ?1 AND limited_at IS NULL", params![history_id, now()])?;
    let kill = s.recordings.lock().unwrap().get_mut(&history_id).and_then(|r| r.kill.take());
    if let Some(kill) = kill {
        let _ = kill.send(());
    }
    let (why, text) = match over {
        Some(limit) => {
            (format!(", the recording limit is {limit} now"), format!("Not recording {name}: the recording limit ({limit}) is reached"))
        }
        None => (" for a channel with a higher priority".into(), format!("Stopped recording {name} for a channel with a higher priority")),
    };
    info!("[{login}] stopped{why}");
    if s.limited.lock().unwrap().insert((login.clone(), stream_id), now()).is_none() {
        s.activity("limit", &login, Some(history_id), text);
    }
    Ok(())
}

/// A stream the recording limit keeps from starting: the open recording it would go on with is marked held back, and
/// Activity hears of it once per stream.
fn hold_back(s: &St, w: &Wanting, limit: usize, k: &Known) -> rusqlite::Result<()> {
    let login = &w.schedules[0].login;
    let waiting = resumed(k, login, &w.stream.id).map(|u| u.0);
    if let Some(id) = waiting {
        let held = "UPDATE history SET limited_at = ?2 WHERE id = ?1 AND limited_at IS NULL";
        s.db.lock().unwrap().execute(held, params![id, now()])?;
    }
    if s.limited.lock().unwrap().insert((login.clone(), w.stream.id.clone()), now()).is_none() {
        let name = display_name(login, &w.stream.user_name);
        info!("[{login}] not recording, the recording limit ({limit}) is reached");
        s.activity("limit", login, waiting, format!("Not recording {name}: the recording limit ({limit}) is reached"));
    }
    Ok(())
}

/// The time after the last part of a recording the limit held back, up to when its stream was last seen: a gap the
/// VOD fills, rather than time silently missing.
fn limited_tail(db: &rusqlite::Connection, history_id: i64) -> rusqlite::Result<()> {
    let limited: Option<(i64, Option<i64>, bool)> = db
        .query_row(
            "SELECT limited_at, (SELECT MAX(at) FROM stream_events WHERE history_id = ?1 AND at <= unixepoch()), paused_for IS NOT NULL
             FROM history WHERE id = ?1 AND limited_at IS NOT NULL",
            [history_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (end, held) = last_part(db, history_id)?;
    if let (Some((since, Some(seen), paused)), Some(end)) = (limited, end)
        && seen > end
    {
        limit_gaps(db, history_id, end, seen, since, cause_before(paused, held.is_some()), held.as_deref())?;
    }
    Ok(())
}

/// `(history id, login, stream id, last end)` of a recording in parts that isn't joined yet (`last_end!`). A part still
/// open ends now: its capture may end while the platforms are polled, and the resume wait starts then.
type Unfinished = (i64, String, String, Option<i64>);

/// When the stream of each unfinished recording was last seen: its resume wait runs from then, not from its last part's end,
/// which is long ago where the limit holds it back, its title pauses it or its disk is full. A stream missing from one poll
/// then doesn't save it. A sight dated ahead of now, by a clock that was set back since, says nothing: it would keep the
/// recording open until the clock is there again.
fn last_seen(db: &rusqlite::Connection) -> rusqlite::Result<HashMap<i64, i64>> {
    db.prepare(
        "SELECT id, (SELECT MAX(at) FROM stream_events e WHERE e.history_id = h.id AND at <= unixepoch()) AS seen
             FROM history h WHERE status = 'recording' AND seen IS NOT NULL",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

fn unfinished(s: &St, only: Option<&str>) -> rusqlite::Result<Vec<Unfinished>> {
    s.db.lock()
        .unwrap()
        .prepare(concat!(
            "SELECT id, login, stream_id, ",
            last_end!("h.id"),
            " FROM history h WHERE status = 'recording' AND stream_id IS NOT NULL AND (?1 IS NULL OR login = ?1)
             AND EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id)"
        ))?
        .query_map([only], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect()
}

/// How long a channel's recording waits for its stream to come back before it is saved.
fn resume_wait(s: &St, login: &str) -> i64 {
    crate::channels::rules(&s.db.lock().unwrap(), login).resume_secs()
}

/// One poll for a paused "all streams" schedule, see `pause_step`.
fn update_pause(s: &St, sch: &db::Schedule, live: bool) -> rusqlite::Result<()> {
    let Some(since) = pause_step(live, sch.offline_since, now()) else {
        info!("[{}] offline for 5 minutes, '{}' schedule resumed", sch.login, sch.kind);
        s.db.lock().unwrap().execute(
            "UPDATE schedules SET skip_stream_id = NULL, offline_since = NULL WHERE login = ?1 AND kind = ?2",
            [&sch.login, &sch.kind],
        )?;
        let text = format!("{}: offline for 5 minutes, recording again", sch.display_name);
        s.activity("schedule_resumed", &sch.login, None, text);
        s.changed("schedules");
        return Ok(());
    };
    s.db.lock()
        .unwrap()
        .execute("UPDATE schedules SET offline_since = ?3 WHERE login = ?1 AND kind = ?2", params![sch.login, sch.kind, since])?;
    Ok(())
}

/// Runs out and stops the running captures whose title has a word their channel's rules pause for.
fn pause_for_titles(s: &St, k: &Known, p: &Polled) -> rusqlite::Result<()> {
    for (login, history_id, stream_id) in &k.running {
        let Some(stream) = p.streams(login).iter().find(|st| &st.id == stream_id) else { continue };
        let rules = k.rules(login);
        let word = crate::channels::pausing_word(rules, &stream.title).filter(|_| pausable(&k.schedules, login, stream_id));
        let (stop, name, changed) = {
            let mut recordings = s.recordings.lock().unwrap();
            let Some(r) = recordings.get_mut(history_id) else { continue };
            let pausing = run_out(word, r.pausing.as_ref().map(|(at, _)| *at), rules.pause_secs(), k.now);
            let changed = pausing != r.pausing;
            let due = pausing.as_ref().is_some_and(|(at, _)| *at <= k.now);
            r.pausing = pausing;
            (if due { r.kill.take() } else { None }, r.display_name.clone(), changed)
        };
        if changed {
            s.changed("recordings");
        }
        if let (Some(kill), Some(word)) = (stop, word) {
            // marked first: a capture that ends finalizes its recording unless it is paused
            mark_paused(s, *history_id, login, &name, word)?;
            let _ = kill.send(());
        }
    }
    Ok(())
}

/// Whether the channel's rules may pause its recording of `stream_id`: an every-stream or planned schedule wants it,
/// and no "this/next stream" (which asked for that stream).
fn pausable(schedules: &[db::Schedule], login: &str, stream_id: &str) -> bool {
    let mut wanting = schedules.iter().filter(|sch| sch.login == login && sch.wants(stream_id)).peekable();
    wanting.peek().is_some() && !wanting.any(db::Schedule::once)
}

/// Marks a recording paused for `word` and says so, once: two polls can see it. True if it wasn't paused yet.
fn mark_paused(s: &St, history_id: i64, login: &str, name: &str, word: &str) -> rusqlite::Result<bool> {
    let marked =
        s.db.lock()
            .unwrap()
            .execute("UPDATE history SET paused_for = ?2 WHERE id = ?1 AND paused_for IS NULL", params![history_id, word])?;
    if marked > 0 {
        info!("[{login}] paused, the title contains \"{word}\"");
        s.activity("recording_paused", login, Some(history_id), format!("{name}: paused, title contains \"{word}\""));
    }
    Ok(marked > 0)
}

/// Pauses a recording waiting to go on whose title has a word its rules pause for. The time since its last part is
/// kept apart as a gap of its own: it lies before the word appeared (or the capture broke during the run-out), so it
/// is still wanted, unlike the pause that follows, which is what holds the recording back from here on, not the limit.
/// Likewise when the word comes back while the limit holds back a recording that was paused before.
fn hold_paused(s: &St, history_id: i64, login: &str, name: &str, word: &str) -> rusqlite::Result<()> {
    let marked = mark_paused(s, history_id, login, name, word)?;
    let db = s.db.lock().unwrap();
    let limited: Option<i64> =
        db.query_row("SELECT limited_at FROM history WHERE id = ?1", [history_id], |r| r.get(0)).optional()?.flatten();
    if let (Some(end), held) = last_part(&db, history_id)? {
        match limited {
            _ if marked => gap_until(&db, history_id, end, now(), cause_before(false, held.is_some()), held.as_deref())?,
            Some(since) => limit_gaps(&db, history_id, end, now(), since, "paused", None)?,
            None => {}
        }
    }
    db.execute("UPDATE history SET limited_at = NULL WHERE id = ?1", [history_id])?;
    Ok(())
}

/// The folder the channel's next part is written to, whose disk has to have room: a recording that goes on stays
/// where it began (`open_recording`), a new one goes into the channel's `root`.
fn written_to(s: &St, login: &str, root: &Path) -> PathBuf {
    let going_on: Option<String> =
        s.db.lock()
            .unwrap()
            .query_row(
                "SELECT file FROM history h WHERE login = ?1 AND status = 'recording'
             AND EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id) ORDER BY id DESC LIMIT 1",
                [login],
                |r| r.get(0),
            )
            .ok();
    going_on.map_or_else(|| root.to_path_buf(), PathBuf::from)
}

/// The room on the disk the channel's next part is written to (`written_to`).
fn disk_for(s: &St, login: &str, root: &Path) -> std::io::Result<capture::Disk> {
    fs4::statvfs(written_to(s, login, root)).map(|st| capture::disk(st.available_space()))
}

fn disk_full(s: &St, login: &str) -> bool {
    capture::full(&written_to(s, login, &crate::storage::root_of_channel(s, login)))
}

/// The channels whose recording the limit holds back and whose disk is full, which a slot wouldn't help (`with_room`).
pub fn limited_without_room(s: &St) -> HashSet<String> {
    let limited: Vec<String> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT DISTINCT login FROM history WHERE status = 'recording' AND limited_at IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default();
    limited.into_iter().filter(|login| disk_full(s, login)).collect()
}

fn start(s: &St, login: &str, quality: &str, stream: &twitch::StreamInfo, rules: &crate::channels::Rules) {
    let name = display_name(login, &stream.user_name);
    let root = crate::storage::root_of_channel(s, login);
    // it decides nothing, and drives that sleep or don't answer would hold up this start and all others
    tokio::task::spawn_blocking({
        let (s, login, name, root) = (s.clone(), login.to_string(), name.clone(), root.clone());
        move || warn_of_disk(&s, &login, &name, &root)
    });
    let layout = crate::naming::Layout::of(s, Platform::of(login), root);
    let opened = match open_recording(&s.db.lock().unwrap(), login, &name, quality, stream, &layout, rules) {
        Ok(o) => o,
        Err(e) => return error!("[{login}] cannot start recording: {e}"),
    };
    let live_at = stream.live_since().filter(|_| Platform::of(login).knows_start());
    // the pause option may have been turned off while the word is still there
    let resumed = opened.paused.as_deref().filter(|word| !stream.title.to_lowercase().contains(&word.to_lowercase()));
    let text = started_text(&name, &opened, resumed, live_at);
    let Opened { history_id, started_at, dir, part_dir, opened_at, restart, .. } = opened;
    s.changed("history");

    let spawned = match services::capture(s, login, &stream.id) {
        Some(Capture::YtDlp { address }) => {
            spawn_ytdlp(&address, quality, &part_dir).map(|children| (children, true)).map_err(|e| format!("Failed to start yt-dlp: {e}"))
        }
        Some(Capture::Streamlink { target, options }) => {
            let options: Vec<String> = options.iter().map(|option| option.to_string()).collect();
            spawn_capture(s, &target, &stream_selector(quality), &options, &part_dir, None, None)
                .map(|children| (children, false))
                .map_err(|e| format!("Failed to start streamlink: {e}"))
        }
        Some(Capture::Extension(manifest)) => match s.extensions.of(&manifest.id) {
            Some(program) => services::extension::spawn(s, &program, login, quality, &stream.id, &part_dir)
                .map(|children| (children, true))
                .map_err(|e| format!("The extension's program can't start: {e}")),
            None => Err("This service isn't installed".to_string()),
        },
        None => Err("Tapedeck has no address for this channel".to_string()),
    };
    let ((tool, ffmpeg), group) = match spawned {
        Ok(children) => children,
        Err(msg) => {
            error!("[{login}] {msg}");
            {
                let db = s.db.lock().unwrap();
                let _ = db.execute("UPDATE history SET error = ?2 WHERE id = ?1", params![history_id, msg]);
                // It goes, so that the gap before it runs on to the next try. An only part ended as it began:
                // nothing of it is missing where its folder is (`finalize::folder_gone`).
                let _ = close_part(&db, history_id, &part_dir.to_string_lossy(), opened_at, false);
            }
            // while the stream is still on and it can be put right; once, though each poll tries again
            if !restart {
                let text = format!("{name}: recording can't start, trying again at each poll. {msg}");
                s.activity("recording_failed", login, Some(history_id), text);
            }
            return;
        }
    };

    let (kill, kill_rx) = oneshot::channel();
    s.recordings.lock().unwrap().insert(
        history_id,
        Recording {
            kill: Some(kill),
            pausing: None,
            login: login.to_string(),
            history_id,
            started_at,
            stream_id: stream.id.clone(),
            quality: quality.to_string(),
            display_name: name.clone(),
            dir,
        },
    );
    info!("[{login}] recording -> {}", part_dir.display());
    s.changed("recordings");
    match (text, restart) {
        (Some(text), true) => {
            tokio::spawn(announce_on_video(s.clone(), login.to_string(), history_id, part_dir.clone(), opened_at, text));
        }
        (Some(text), false) => s.activity("recording_started", login, Some(history_id), text),
        (None, _) => {}
    }
    tokio::spawn(run(s.clone(), login.to_string(), history_id, part_dir, tool, ffmpeg, kill_rx, group));
}

/// Notes why the stream couldn't be recorded any more when a part's capture ended, for the gap until the next part.
fn note_held(s: &St, history_id: i64, part_dir: &Path, why: &str) {
    let held = "UPDATE recording_parts SET held = ?3 WHERE history_id = ?1 AND dir = ?2";
    let _ = s.db.lock().unwrap().execute(held, params![history_id, part_dir.to_string_lossy(), why]);
}

/// What the activity log says about a part that starts, if anything: going on once a stream that was held is back
/// broke nothing, so that says nothing.
fn started_text(name: &str, opened: &Opened, resumed: Option<&str>, live_at: Option<i64>) -> Option<String> {
    Some(match (opened.restart, opened.held, resumed, live_at) {
        (true, true, ..) => return None,
        (true, false, Some(word), _) => format!("{name}: resumed, title no longer contains \"{word}\""),
        (true, false, None, _) if opened.limited => format!("{name}: recording goes on, a slot is free"),
        (true, false, None, _) => format!("{name}: recording restarted after an interruption"),
        // a stream that has run for half a day (a 24/7 one) didn't just go live
        (false, _, _, Some(live_at)) if opened.started_at - live_at < 12 * 3600 => {
            format!("{name} went live, recording started {} later", delay(opened.started_at - live_at))
        }
        (false, _, _, Some(_)) => format!("{name}: recording started"),
        (false, _, _, None) => format!("{name} went live, recording started"),
    })
}

/// Once a restarted part has video, tells of the restart and ends a pause for a word in the title
/// (`history.paused_for`): right after a stream ended, its platform may still call it live for a while, and a capture
/// started then gets none (`finalize::close_part` drops that part, and its recording stays paused). The part is
/// found by its start, as the next part may get the folder of a dropped one.
async fn announce_on_video(s: St, login: String, history_id: i64, part_dir: PathBuf, opened_at: i64, text: String) {
    let dir = part_dir.to_string_lossy().into_owned();
    loop {
        let part =
            s.db.lock()
                .unwrap()
                .query_row(
                    "SELECT ended_at FROM recording_parts WHERE history_id = ?1 AND dir = ?2 AND started_at = ?3",
                    params![history_id, dir, opened_at],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional();
        match part {
            Ok(Some(_)) if capture::has_video(&part_dir) => {
                let _ = s.db.lock().unwrap().execute("UPDATE history SET paused_for = NULL WHERE id = ?1", [history_id]);
                return s.activity("recording_started", &login, Some(history_id), text);
            }
            // still waiting for its first segment
            Ok(Some(None)) => tokio::time::sleep(Duration::from_secs(2)).await,
            // dropped, or ended without video (its capture couldn't start)
            _ => return,
        }
    }
}

/// A YouTube part's first segment: stored with the part, it closes the segment range of the gap before
/// the part (from the stream's first segment, or the previous part's last), which is then fetched from
/// YouTube's rewind window while the stream is still live.
fn first_segment(s: &St, history_id: i64, part_dir: &Path, n: i64) {
    let dir = part_dir.to_string_lossy();
    let marked = (|| -> rusqlite::Result<usize> {
        let db = s.db.lock().unwrap();
        db.execute("UPDATE recording_parts SET first_seq = ?3 WHERE history_id = ?1 AND dir = ?2", params![history_id, dir, n])?;
        let started_at: i64 =
            db.query_row("SELECT started_at FROM recording_parts WHERE history_id = ?1 AND dir = ?2", params![history_id, dir], |r| {
                r.get(0)
            })?;
        let previous: Option<(String, Option<i64>, Option<i64>)> = db
            .query_row(
                "SELECT dir, last_seq, ended_at FROM recording_parts WHERE history_id = ?1 AND from_vod = 0 AND started_at < ?2
                 ORDER BY idx DESC LIMIT 1",
                params![history_id, started_at],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        // a network share takes its time to answer
        drop(db);
        // up to 0.2.0 a capture saved the number in the database: a part that has one there got no file
        let (last, previous_end) =
            previous.map_or((None, None), |(dir, saved, end)| (saved.or_else(|| capture::last_segment(Path::new(&dir))), end));
        let db = s.db.lock().unwrap();
        // Where nothing was recorded before this part (the captures before it got no video), the missed start runs up to it.
        // Not over a pause, which isn't wanted.
        let tx = db.unchecked_transaction()?;
        let runs_on = tx.execute(
            "UPDATE gaps SET to_at = ?2 WHERE history_id = ?1 AND cause = 'head' AND filled = 0 AND to_at < ?2
             AND NOT EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1 AND from_vod = 0 AND started_at < ?2 AND first_seq IS NOT NULL)
             AND NOT EXISTS(SELECT 1 FROM gaps WHERE history_id = ?1 AND cause = 'paused')",
            [history_id, started_at],
        )?;
        if runs_on > 0 {
            tx.execute(
                "DELETE FROM gaps WHERE history_id = ?1 AND to_at <= ?2 AND filled = 0 AND cause IN ('interrupted', 'limit')",
                [history_id, started_at],
            )?;
        }
        tx.commit()?;
        // The segments after the previous part's last are known, not where a gap that starts later (after a pause) begins
        // among them: such a gap stays unfilled rather than fetched from the wrong place.
        db.execute(
            "UPDATE gaps SET from_seq = CASE cause WHEN 'head' THEN 0 ELSE ?3 END, to_seq = ?4
             WHERE history_id = ?1 AND to_at = ?2 AND filled = 0 AND cause IN ('head', 'interrupted', 'limit')
             AND (cause = 'head' OR from_at = ?5)",
            params![history_id, started_at, last.map(|last| last + 1), n, previous_end],
        )
    })();
    match marked {
        Ok(gaps) if gaps > 0 => {
            tokio::spawn(crate::youtube::fill_gaps(s.clone(), history_id));
        }
        Ok(_) => {}
        Err(e) => warn!("history {history_id}: {e}"),
    }
}

/// A members-only stream on a scheduled channel goes in the activity log once: streamlink records it
/// only with a member's cookies.
fn members_warnings(s: &St, schedules: &[db::Schedule], members: &[(String, String, String)]) {
    for (key, id, title) in members {
        let Some(sch) = schedules.iter().find(|sch| &sch.login == key) else { continue };
        if s.youtube.warned.lock().unwrap().insert(id.clone()) {
            s.activity(
                "members_only",
                key,
                None,
                format!(
                    "{}: \"{title}\" is for channel members only; add a member's cookies in Settings › YouTube to record it",
                    sch.display_name
                ),
            );
        }
    }
}

/// Says so when a recording that starts goes where it may not be found, or may not fit. A drive that is away doesn't keep it
/// from starting: on the disk below its mount point is better than not at all.
fn warn_of_disk(s: &St, login: &str, name: &str, root: &Path) {
    if crate::storage::Folders::read(s).away(s, root) {
        let folder = root.display();
        disk_warning(
            s,
            login,
            &format!("{name}: recording to {folder}, where the earlier recordings are missing. Is its drive connected?"),
        );
    } else if let Ok(capture::Disk::Low) = disk_for(s, login, root) {
        disk_warning(s, login, &format!("{name}: recording, but less than 20 GB are free"));
    }
}

/// At most one disk warning per channel an hour, though the poller tries again every interval.
fn disk_warning(s: &St, login: &str, text: &str) {
    let recent: bool =
        s.db.lock()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM activity WHERE kind = 'disk' AND login = ?1 AND at > ?2)",
                params![login, now() - 3600],
                |r| r.get(0),
            )
            .unwrap_or(false);
    if !recent {
        warn!("[{login}] {text}");
        s.activity("disk", login, None, text.to_string());
    }
}

struct Opened {
    history_id: i64,
    started_at: i64,
    dir: PathBuf,
    part_dir: PathBuf,
    /// When the new part started.
    opened_at: i64,
    restart: bool,
    /// The word in its title that its channel's rules paused it for, until the new part has video.
    paused: Option<String>,
    /// The gap before the part is its stream being held, which broke nothing.
    held: bool,
    /// The recording limit held it back until now.
    limited: bool,
}

/// The recording of this stream that isn't joined yet (its capture is starting again), else a new one,
/// and a new part in it. The time since the previous part ended is a gap, and so is a new recording's
/// missed start with `from_start`. A gap ends at the second the part after it starts.
fn open_recording(
    db: &rusqlite::Connection,
    login: &str,
    name: &str,
    quality: &str,
    stream: &twitch::StreamInfo,
    layout: &crate::naming::Layout,
    rules: &crate::channels::Rules,
) -> rusqlite::Result<Opened> {
    let at = now();
    let unfinished = |same_stream: bool| {
        db.query_row(
            concat!(
                "SELECT id, file, started_at, paused_for, limited_at FROM history h
                 WHERE login = ?1 AND (stream_id = ?2 OR NOT ?3) AND status = 'recording'
                 AND EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id)
                 AND (?3 OR (",
                last_end!("h.id"),
                " >= ?4 AND NOT EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id AND p.ended_at IS NULL)))
                 ORDER BY id DESC LIMIT 1"
            ),
            params![login, stream.id, same_stream, at - rules.resume_secs()],
            |r| Ok::<(i64, String, i64, Option<String>, Option<i64>), _>((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
    };
    let mut existing = unfinished(true)?;
    let mut new_stream = false;
    if existing.is_none() && !Platform::of(login).one_video() {
        existing = unfinished(false)?;
        if let Some((id, ..)) = existing {
            db.execute("UPDATE history SET stream_id = ?2 WHERE id = ?1", params![id, stream.id])?;
            new_stream = true;
        }
    }
    let restart = existing.is_some();
    let (history_id, dir, started_at, paused, limited) = match existing {
        Some((id, dir, started_at, paused, limited)) => (id, PathBuf::from(dir), started_at, paused, limited),
        None => {
            let fields = crate::naming::Fields {
                platform: Platform::of(login),
                channel: name,
                login,
                title: &stream.title,
                game: &stream.game_name,
                stream_id: &stream.id,
                quality,
                at: crate::local(now()),
            };
            let dir = layout.place(db, &fields)?;
            let stream_started_at = stream.live_since();
            db.execute(
                "INSERT INTO history(login, stream_id, title, quality, file, started_at, status, display_name,
                                     stream_started_at, user_id, language)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'recording', ?7, ?8, ?9, ?10)",
                params![
                    login,
                    stream.id,
                    stream.title,
                    quality,
                    dir.to_string_lossy(),
                    at,
                    name,
                    stream_started_at,
                    stream.user_id,
                    Some(&stream.language).filter(|l| !l.is_empty())
                ],
            )?;
            let id = db.last_insert_rowid();
            record_event(db, id, stream)?;
            if let Some((from, to)) = head_gap(Platform::of(login), rules.records_from_start(login), stream_started_at, at) {
                db.execute("INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (?1, ?2, ?3, 'head')", params![id, from, to])?;
            }
            (id, dir, at, None, None)
        }
    };
    let idx: i64 =
        db.query_row("SELECT COALESCE(MAX(idx), 0) + 1 FROM recording_parts WHERE history_id = ?1", [history_id], |r| r.get(0))?;
    let (previous_end, held) = last_part(db, history_id)?;
    // While the channel was offline between two streams there was nothing to miss or fetch.
    let cause = if new_stream { "offline" } else { cause_before(paused.is_some(), held.is_some()) };
    if limited.is_some() {
        db.execute("UPDATE history SET limited_at = NULL WHERE id = ?1", [history_id])?;
    }
    if let Some(end) = previous_end {
        match limited.filter(|_| !new_stream) {
            Some(since) => limit_gaps(db, history_id, end, at, since, cause, held.as_deref())?,
            None => gap_until(db, history_id, end, at, cause, held.as_deref())?,
        }
    }
    let part_dir = dir.join(format!("p{idx}"));
    db.execute(
        "INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (?1, ?2, ?3, ?4)",
        params![history_id, idx, part_dir.to_string_lossy(), at],
    )?;
    Ok(Opened {
        history_id,
        started_at,
        dir,
        part_dir,
        opened_at: at,
        restart,
        paused,
        held: cause == "held" && limited.is_none(),
        limited: limited.is_some(),
    })
}

/// Why a recording waited between parts: what its rules paused for isn't wanted, and a stream that was held
/// (a private show, say) broke nothing.
fn cause_before(paused: bool, held: bool) -> &'static str {
    match (paused, held) {
        (true, _) => "paused",
        (false, true) => "held",
        (false, false) => "interrupted",
    }
}

/// The gaps of a recording the limit held back since `since`, from its last part's `end` to `at`: what kept it from
/// going on before (`before`: a title pause, a stream that was held) up to `since`, the limit's after. A pause stays a
/// pause, so what the rules didn't want isn't fetched. A broken capture's time is fetched like the limit's, so that is
/// one `limit` gap from `end`: a YouTube gap is only fetched when it starts where the previous part ended (`first_segment`).
fn limit_gaps(
    db: &rusqlite::Connection,
    history_id: i64,
    end: i64,
    at: i64,
    since: i64,
    before: &str,
    held: Option<&str>,
) -> rusqlite::Result<()> {
    let since = if before == "interrupted" { end } else { since };
    if since > end {
        gap_until(db, history_id, end, since.min(at), before, held)?;
    }
    if at > since {
        gap_until(db, history_id, end, at, "limit", None)?;
    }
    Ok(())
}

/// Whether two gap causes make one gap: the same, or a broken capture and the limit, which are fetched alike. One gap from
/// the previous part's end is what YouTube can fetch (`first_segment`); it keeps `limit`.
fn fetched_alike(a: &str, b: &str) -> bool {
    a == b || matches!((a, b), ("interrupted", "limit") | ("limit", "interrupted"))
}

/// When a recording's last captured part ended, and why its stream was held then.
fn last_part(db: &rusqlite::Connection, history_id: i64) -> rusqlite::Result<(Option<i64>, Option<String>)> {
    Ok(db
        .query_row(
            "SELECT ended_at, held FROM recording_parts WHERE history_id = ?1 AND from_vod = 0 ORDER BY idx DESC LIMIT 1",
            [history_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default())
}

/// Runs the gaps after a recording's last part (which ended at `end`) on to `at`. The last of them goes on when its cause
/// is the same (`fetched_alike`), or either is `offline`, which then wins (what lies between two streams isn't in the VOD);
/// otherwise a gap of `cause` starts where it ends. Such a gap is left by a part that got no video (dropped, or the
/// recording's only one, whose gap ends with it: `finalize::close_part`), or by a pause decided while no capture ran
/// (`hold_paused`). A `held` gap keeps why the room wasn't public when it began.
fn gap_until(db: &rusqlite::Connection, history_id: i64, end: i64, at: i64, cause: &str, held: Option<&str>) -> rusqlite::Result<()> {
    let last: Option<(i64, i64, String)> = db
        .query_row(
            "SELECT id, to_at, cause FROM gaps WHERE history_id = ?1 AND to_at >= ?2 AND filled = 0
             AND cause IN ('interrupted', 'offline', 'paused', 'held', 'limit') ORDER BY to_at DESC LIMIT 1",
            params![history_id, end],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match last {
        // a gap never runs backwards: what was already counted as missed stays so
        Some((id, _, last)) if fetched_alike(&last, cause) || last == "offline" || cause == "offline" => db.execute(
            "UPDATE gaps SET to_at = MAX(to_at, ?2), cause = CASE WHEN ?3 = 'offline' OR (?3 = 'limit' AND cause = 'interrupted') THEN ?3 ELSE cause END,
                             held = CASE WHEN ?3 = 'offline' THEN NULL ELSE held END WHERE id = ?1",
            params![id, at, cause],
        ),
        last if last.as_ref().map_or(end, |(_, to, _)| *to) > at => Ok(0),
        last => db.execute(
            "INSERT INTO gaps(history_id, from_at, to_at, cause, held) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![history_id, last.map_or(end, |(_, to, _)| to), at, cause, held.filter(|_| cause == "held")],
        ),
    }?;
    Ok(())
}

/// What the stream showed at this poll; chapters and the viewer graph come from these rows.
fn record_event(db: &rusqlite::Connection, history_id: i64, stream: &twitch::StreamInfo) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO stream_events(history_id, at, title, game_name, viewer_count) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![history_id, now(), stream.title, stream.game_name, stream.viewer_count as i64],
    )
}

/// How long after going live a recording started: "47 s", "12 min", "2 h 5 min".
pub fn delay(secs: i64) -> String {
    match secs.max(0) {
        s if s < 90 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// streamlink writing the stream to stdout (no `-o` templating with its {} in paths, no overwrite
/// prompts), piped into ffmpeg cutting it into 6 s segments with a playlist in `part_dir`. Only video
/// and audio are kept: Twitch's timed metadata can't go into the MP4 later. With a `rate` (bytes a second) the stream
/// passes through `throttle` on its way; live captures never get one, so a recording never falls behind its stream. With
/// `secs` ffmpeg stops after that much video.
pub fn spawn_capture(
    s: &St,
    target: &str,
    selector: &str,
    extra: &[String],
    part_dir: &Path,
    rate: Option<u64>,
    secs: Option<i64>,
) -> std::io::Result<(Child, Child)> {
    std::fs::create_dir_all(part_dir)?;
    let mut args = streamlink_args(s, target)?;
    args.extend(extra.iter().cloned());
    // after `--` an address can't be read as an option, whatever it starts with
    args.extend(["--".to_string(), target.to_string(), selector.to_string()]);
    let mut streamlink = Command::new("streamlink");
    streamlink.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(target_os = "linux")]
    die_with_parent(streamlink.as_std_mut(), libc::SIGTERM);
    let mut streamlink = streamlink.logged().spawn()?;
    let stdout = streamlink.stdout.take().unwrap();
    let Some(rate) = rate else {
        return Ok((streamlink, spawn_segmenter(part_dir, stdout.try_into()?, secs)?));
    };
    let mut ffmpeg = spawn_segmenter(part_dir, Stdio::piped(), secs)?;
    tokio::spawn(throttle(stdout, ffmpeg.stdin.take().unwrap(), rate));
    Ok((streamlink, ffmpeg))
}

/// yt-dlp writing another site's stream to stdout, piped into the segmenter as streamlink's is, and kept and stopped
/// the same way. In a process group of its own, which `run` stops with it: yt-dlp hands a live HLS stream to an ffmpeg
/// of its own, which stopping yt-dlp alone would leave writing into the segmenter.
fn spawn_ytdlp(address: &str, quality: &str, part_dir: &Path) -> std::io::Result<(Child, Child)> {
    std::fs::create_dir_all(part_dir)?;
    let mut ytdlp = ytdlp_capture(address, quality);
    ytdlp.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    ytdlp.process_group(0);
    #[cfg(target_os = "linux")]
    die_with_parent(ytdlp.as_std_mut(), libc::SIGTERM);
    let mut ytdlp = ytdlp.logged().spawn()?;
    let segmenter = spawn_dying_segmenter(part_dir, ytdlp.stdout.take().unwrap().try_into()?)?;
    Ok((ytdlp, segmenter))
}

/// The segmenter for a tool that runs an ffmpeg of its own, which outlives the tool when Tapedeck is killed: it must not go on
/// writing what that one sends. Killed at once, as a container or service that stops tells every process to end, too: told
/// twice, ffmpeg gives up on what it writes and leaves an empty playlist. What it hadn't listed yet, `leftovers` adds.
pub(crate) fn spawn_dying_segmenter(part_dir: &Path, input: Stdio) -> std::io::Result<Child> {
    let mut ffmpeg = segmenter(part_dir, PIPED);
    ffmpeg.stdin(input);
    #[cfg(target_os = "linux")]
    die_with_parent(ffmpeg.as_std_mut(), libc::SIGKILL);
    ffmpeg.logged().spawn()
}

fn ytdlp_capture(address: &str, quality: &str) -> Command {
    let mut ytdlp = Command::new("yt-dlp");
    ytdlp.args(crate::sites::ytdlp_capture_args(address, quality));
    ytdlp
}

/// Kills the process group a tool leads with everything in it (the ffmpeg yt-dlp runs). `pid` is the tool's, taken while it
/// runs. Windows has no such groups: there `taskkill` ends the tool's process tree.
pub(crate) async fn kill_group(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    // SAFETY: kill only sends a signal
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    let _ = Command::from(taskkill(pid)).logged().status().await;
}

#[cfg(windows)]
pub(crate) fn taskkill(pid: u32) -> std::process::Command {
    let mut taskkill = std::process::Command::new("taskkill");
    taskkill.args(["/F", "/T", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
    taskkill
}

/// Copies `from` into `to` at `rate` bytes a second at most, until either side closes. It owns both ends of the pipe
/// between the two processes, so ffmpeg reads EOF when streamlink ends, and streamlink a broken pipe when ffmpeg does.
async fn throttle(mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin, rate: u64) {
    // chunks of a tenth of a second's worth: a pause is short, so a side that went away is noticed soon after
    let mut chunk = vec![0; (rate / 10).clamp(4096, 64 * 1024) as usize];
    let clock = std::time::Instant::now();
    let mut pace = capture::Pace::new(rate, 0);
    loop {
        let n = match from.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if to.write_all(&chunk[..n]).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(pace.wait(n as u64, clock.elapsed().as_millis() as u64))).await;
    }
}

/// What streamlink is told before the target: where to write, and what the target's service needs.
fn streamlink_args(s: &St, target: &str) -> std::io::Result<Vec<String>> {
    let mut args = vec!["--stdout".to_string()];
    // a YouTube capture's segment numbers tell which segments a gap misses (see youtube::fill_gaps)
    if target.starts_with("https://www.youtube.com/") {
        args.extend(["--loglevel".to_string(), "debug".to_string()]);
        if let Some(cookies) = crate::youtube::cookies_file(s) {
            args.extend(["--http-cookies-file".to_string(), cookies.display().to_string()]);
        }
    }
    if target.starts_with("twitch.tv/") {
        args.push("--twitch-supported-codecs=h264,h265,av1".to_string());
        if let Some(token) = s.setting("oauth_token").filter(|t| !t.is_empty()) {
            // `--config` replaces streamlink's own config file, so that goes first (the last one wins)
            for config in streamlink_config().into_iter().chain([twitch_config(s, &token)?]) {
                args.extend(["--config".to_string(), config.display().to_string()]);
            }
        }
    }
    Ok(args)
}

fn twitch_config_file(s: &St) -> PathBuf {
    s.config_dir.join("streamlink-twitch.conf")
}

/// Removes the copy of the Twitch token that streamlink reads, once the token is removed in Settings.
pub fn remove_twitch_config(s: &St) -> std::io::Result<()> {
    match std::fs::remove_file(twitch_config_file(s)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// streamlink's config file with the Twitch token, which as an argument would show in every process list on the
/// machine (`ps`, `/proc/<pid>/cmdline`, the Docker host's). It is next to the database, which holds the token
/// anyway, and only Tapedeck may read it. Written anew each time, so a changed token goes in.
fn twitch_config(s: &St, token: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    // each write to its own file, renamed into place: two captures starting at once never read half of one
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let path = twitch_config_file(s);
    let tmp = path.with_extension(format!("tmp{}", WRITES.fetch_add(1, Ordering::Relaxed)));
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    // the token is letters and digits (api/settings.rs), so it can't add lines of its own
    file.open(&tmp)?.write_all(format!("twitch-api-header=Authorization=OAuth {token}\n").as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// The config file streamlink reads when it isn't given one (streamlink_cli/constants.py), if there is one.
fn streamlink_config() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?
    };
    Some(dir.join("streamlink").join("config")).filter(|p| p.is_file())
}

// kill_on_drop doesn't run when a supervisor kills tapedeck, and an orphaned streamlink would keep writing a part the
// restarted tapedeck already closed; its ffmpeg then reads EOF and ends cleanly. PDEATHSIG fires when the spawning
// *thread* exits, so callers must stay on tokio workers, never spawn_blocking.
#[cfg(target_os = "linux")]
pub(crate) fn die_with_parent(cmd: &mut std::process::Command, signal: libc::c_int) {
    use std::os::unix::process::CommandExt;
    // SAFETY: prctl is async-signal-safe and touches no memory of the parent
    unsafe {
        cmd.pre_exec(move || match libc::prctl(libc::PR_SET_PDEATHSIG, signal) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
    }
}

/// ffmpeg's input when a tool pipes it the stream: its video and sound.
const PIPED: [&str; 6] = ["-i", "pipe:0", "-map", "0:v?", "-map", "0:a?"];

/// ffmpeg cutting a transport stream from `input` into a part's segments and `index.m3u8`, the first `secs` of it or all.
pub fn spawn_segmenter(part_dir: &Path, input: Stdio, secs: Option<i64>) -> std::io::Result<Child> {
    let limit = secs.map(|secs| ["-t".to_string(), secs.to_string()]);
    segmenter(part_dir, PIPED.map(String::from).into_iter().chain(limit.into_iter().flatten())).stdin(input).logged().spawn()
}

/// ffmpeg copying `inputs` into a part's segments and `index.m3u8`.
pub fn segmenter<I: AsRef<std::ffi::OsStr>>(part_dir: &Path, inputs: impl IntoIterator<Item = I>) -> Command {
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg
        .args(["-hide_banner", "-loglevel", "error"])
        .args(inputs)
        .args(["-c", "copy", "-f", "segment", "-segment_time", "6", "-segment_format", "mpegts"])
        // each frame reaches the segment being written as it comes, for whoever watches it live
        .args(["-segment_format_options", "flush_packets=1"])
        .args(["-segment_list", "index.m3u8", "-segment_list_type", "m3u8", "seg%05d.ts"])
        .current_dir(part_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ffmpeg
}

pub enum End {
    Exited,
    Stopped,
    Stalled,
    DiskFull,
    /// An extension's capture that was told to end, as its stream can't be recorded any more, and didn't.
    Overdue,
}

/// How often a capture's watchdog looks at it.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 15_000 });

/// A capture that ends with its newest video older than this had been getting none.
const QUIET_SECS: i64 = 30;

/// What is seen of a running capture.
#[derive(Default)]
pub struct Watched {
    /// Set while streamlink filters out an ad break and writes nothing: not a stall, but a gap.
    ad_since: Mutex<Option<i64>>,
    /// When its newest video was written, or an ad break gave way to it; none before the first.
    wrote: Mutex<Option<i64>>,
}

impl Watched {
    /// Notes that an ad break ended `now`, and returns since when it was on. Its end counts as video, which comes again from
    /// here: the newest that was written is from before the break until the watchdog looks again, and a capture that ended
    /// meanwhile would end there, with the break's gap counted twice, or be taken for a stalled one.
    fn ad_ended(&self, now: i64) -> Option<i64> {
        // before the break is over, so that the watchdog, which asks about the break first, never sees neither
        *self.wrote.lock().unwrap() = Some(now);
        self.ad_since.lock().unwrap().take()
    }

    /// When the video of a capture that ended `now` did: a stall is noticed, and streamlink gives up on a dead connection,
    /// only after a minute without any, and an ad break may still have been on. That time is a gap, not part of the video.
    fn video_end(&self, now: i64) -> i64 {
        self.wrote.lock().unwrap().filter(|wrote| now - wrote > QUIET_SECS).unwrap_or(now)
    }
}

/// Watches a capture until it ends or is stopped, then closes its part. `streamlink` is whichever tool writes the stream
/// (yt-dlp for some other sites); with `group` it leads a process group of its own, stopped as a whole.
#[expect(clippy::too_many_arguments, reason = "a capture's parts, each needed")]
async fn run(
    s: St,
    login: String,
    history_id: i64,
    part_dir: PathBuf,
    mut streamlink: Child,
    mut ffmpeg: Child,
    kill_rx: oneshot::Receiver<()>,
    group: bool,
) {
    let watched: Arc<Watched> = Default::default();
    let pid = streamlink.id();
    let extension = s.extensions.of_key(&login);
    let mut told = extension.as_ref().and_then(|_| services::extension::told_to_end(&s, &login));
    let stderr = streamlink.stderr.take().unwrap();
    let (prefix, seen, state, dir) = (login.clone(), watched.clone(), s.clone(), part_dir.clone());
    // the tools print another site's address, which may carry a token
    let address =
        (Platform::of(&login) == Platform::Other).then(|| crate::sites::capture(&s, &login)).flatten().map(|(_, address)| address);
    let program = extension.clone();
    let mut tail = tokio::spawn(async move {
        let (mut from, mut raw) = (BufReader::new(stderr), Vec::new());
        let mut tail = VecDeque::with_capacity(20);
        let mut first = true;
        while let Ok(true) = crate::logs::next_line(&mut from, &mut raw, 64 * 1024).await {
            // a progress display writes over its line again and again: what it says last
            let mut line = String::from_utf8_lossy(&raw).rsplit('\r').next().unwrap_or_default().to_string();
            if let Some(program) = &program {
                if services::extension::asks_to_renew(&state, &prefix, &line) {
                    continue;
                }
                line = services::extension::hide(&state, program.manifest, &line);
            }
            match capture::parse_streamlink_line(&line) {
                Some(capture::LogEvent::Segment(n)) => {
                    if std::mem::take(&mut first) {
                        first_segment(&state, history_id, &dir, n);
                    }
                    // each as it comes: a server that is stopped or killed never sees the capture end, and the gap after the
                    // part is only fetched when this says where it begins
                    let part = dir.clone();
                    let _ = tokio::task::spawn_blocking(move || capture::note_last_segment(&part, n)).await;
                }
                Some(capture::LogEvent::AdStart) => *seen.ad_since.lock().unwrap() = Some(now()),
                Some(capture::LogEvent::AdEnd) => {
                    let to = now();
                    if let Some(from) = seen.ad_ended(to) {
                        let _ = state.db.lock().unwrap().execute(
                            "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (?1, ?2, ?3, 'ad')",
                            params![history_id, from, to],
                        );
                    }
                }
                None => {}
            }
            let line = crate::sites::hide_secrets(&line, address.as_deref());
            let level = capture::streamlink_level(&line);
            crate::logs::write(level, format!("[{prefix}] {line}"));
            // YouTube captures log at debug level for their segment numbers; that's no news
            if level == crate::logs::Level::Debug {
                continue;
            }
            if tail.len() == 20 {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        Vec::from(tail).join("\n")
    });
    let ffmpeg_errors = said(ffmpeg.stderr.take().unwrap());

    let end = tokio::select! {
        _ = streamlink.wait() => End::Exited,
        _ = kill_rx => End::Stopped,
        end = watchdog(&part_dir, &watched) => end,
        _ = async {
            match &mut told {
                Some(told) => services::extension::overdue(told).await,
                None => std::future::pending().await,
            }
        } => End::Overdue,
    };
    let ended_at = watched.video_end(now());
    if extension.is_some() && matches!(end, End::Stopped | End::Stalled | End::DiskFull) {
        services::extension::end(&s, &login, &mut streamlink).await;
    }
    // an extension's program may leave one of its own behind, which would go on sending video
    if extension.is_some() || (group && !matches!(end, End::Exited)) {
        kill_group(pid).await;
    }
    if !matches!(end, End::Exited) {
        let _ = streamlink.kill().await;
    }
    let success = streamlink.wait().await.is_ok_and(|st| st.success());
    // ffmpeg ends once streamlink's output closes; don't wait forever on a hung one
    if tokio::time::timeout(Duration::from_secs(30), ffmpeg.wait()).await.is_err() {
        let _ = ffmpeg.kill().await;
    }
    // while the capture still counts as running: a tick that saw the site live meanwhile can't claim a stream that turns out
    // a finished video or over
    if Platform::of(&login) == Platform::Other
        && let Err(e) = crate::sites::end_if_finished(&s, &login, history_id, &part_dir, matches!(end, End::Exited) && success)
    {
        error!("history {history_id}: {e}");
    }
    // a process yt-dlp started may still hold its stderr after it ended
    let tail = match tokio::time::timeout(Duration::from_secs(30), &mut tail).await {
        Ok(read) => read.unwrap_or_default(),
        Err(_) => {
            tail.abort();
            Default::default()
        }
    };
    let ffmpeg_errors = ffmpeg_errors.await.unwrap_or_default();
    // however it ends when it is told to, that is no failure
    let told = told.is_some_and(|told| *told.borrow());
    let note = match end {
        End::Exited if !success && !told => Some(tail),
        _ => watchdog_note(&end),
    };
    let notes: Vec<String> = [note, Some(ffmpeg_errors.trim().to_string())].into_iter().flatten().filter(|n| !n.is_empty()).collect();

    let how = match end {
        End::Exited if success || told => "stream ended",
        End::Exited => "error",
        End::Stopped => "stopped",
        End::Stalled => "stalled",
        End::DiskFull => "disk full",
        End::Overdue => "told to end",
    };
    info!("[{login}] capture ended ({how})");
    // marked before the part is closed, so no poll opens the next one without it
    // by the program that answers now, which an update may have replaced since the capture began
    if let Some(program) = s.extensions.of_key(&login)
        && let Some(held) = program.held(&login)
    {
        note_held(&s, history_id, &part_dir, &held);
    }
    let note = (!notes.is_empty()).then(|| notes.join("\n\n"));
    finish_part(&s, &login, history_id, &part_dir, ended_at, matches!(end, End::Stopped), note).await;
}

/// Why the watchdog ended a capture, for the recording's error.
pub fn watchdog_note(end: &End) -> Option<String> {
    match end {
        End::Stalled => Some(format!("No new video for {} s, so the capture was restarted.", capture::STALL_SECS)),
        End::DiskFull => Some("The disk is almost full, so recording stopped.".to_string()),
        End::Exited | End::Stopped | End::Overdue => None,
    }
}

/// Ends the capture when it stops writing (outside ad breaks) or the disk fills up.
pub async fn watchdog(part_dir: &Path, watched: &Watched) -> End {
    let started = now();
    let (mut newest, mut looked) = (None, started);
    loop {
        tokio::time::sleep(LOOK).await;
        let (write, at) = (capture::last_write(part_dir), now());
        if write.is_some() && write != newest {
            // by this machine's clock, where the share's runs behind or ahead
            let wrote = write.filter(|write| (looked..=at).contains(write)).unwrap_or(at);
            *watched.wrote.lock().unwrap() = Some(wrote);
            newest = write;
        }
        looked = at;
        let ad_since = *watched.ad_since.lock().unwrap();
        let last = watched.wrote.lock().unwrap().unwrap_or(started);
        if capture::stalled(last, ad_since, at) {
            return End::Stalled;
        }
        // the disk this part is written to, whichever root it is in
        if fs4::statvfs(part_dir).is_ok_and(|st| capture::out_of_room(st.available_space())) {
            return End::DiskFull;
        }
    }
}

/// Streamlink stream list for a quality. Twitch names streams with their framerate ("1080p60",
/// "720p30"), so a resolution tries the higher framerate first; `best` catches missing qualities.
pub fn stream_selector(quality: &str) -> String {
    match quality {
        "best" | "worst" => quality.to_string(),
        "audio_only" => "audio_only,best".to_string(),
        res => format!("{res}60,{res}30,{res},best"),
    }
}

/// Runs `work` on recording `id` (fetching what it missed, joining it) unless the user puts `id` in `skip`,
/// before or while it runs. Dropping it kills its downloads or ffmpeg.
pub async fn unless_skipped<F: std::future::Future>(s: &St, skip: &Mutex<HashSet<i64>>, id: i64, work: F) -> Option<F::Output> {
    let skipped = async {
        loop {
            let notified = s.skipped.notified();
            if skip.lock().unwrap().contains(&id) {
                return;
            }
            notified.await;
        }
    };
    tokio::select! {
        biased;
        () = skipped => None,
        out = work => Some(out),
    }
}

/// A frame from around `at_secs`, `width` pixels wide (`library::thumbnail_width`), saved as `jpg`: of the next 10 s
/// of frames, ffmpeg's `thumbnail` filter picks the most typical one (not a cut, a fade or a black frame). The JPEG
/// encoder takes full-range video only, and streams are limited range.
pub async fn thumbnail(video: &Path, jpg: &Path, at_secs: i64, width: u32) -> Result<(), String> {
    frame(video, jpg, at_secs as f64, &format!("thumbnail=300,scale={width}:-2,format=yuvj420p")).await
}

/// One frame of `video` (or an image) at `at_secs`, through ffmpeg's `filter`, as a JPEG.
pub async fn frame(video: &Path, jpg: &Path, at_secs: f64, filter: &str) -> Result<(), String> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-ss", &at_secs.to_string(), "-i"])
        .arg(video)
        // `-update`: else the name is a pattern, and a title with `%d` in it gets another one
        .args(["-frames:v", "1", "-vf", filter, "-update", "1"])
        .arg(jpg)
        .stdin(Stdio::null())
        .logged()
        .output()
        .await
        .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
    // audio-only recordings or a seek past the end exit without writing a frame
    if out.status.success() && std::fs::metadata(jpg).is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    let _ = std::fs::remove_file(jpg);
    Err(format!("No thumbnail: {}", String::from_utf8_lossy(&out.stderr).trim()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Action::*, *};
    use crate::{channels::Rules, one, seed, twitch::StreamInfo, until, youtube_fixture as fixture};
    use axum::{
        Json,
        extract::Query,
        http::StatusCode,
        routing::{get, post},
    };
    use serde_json::{Value, json};

    #[test]
    fn slots_go_to_the_highest_ranks() {
        // the cap, the running captures (rank, since), the ranks wanting to start and which of them got no video before
        // (none for `&[]`): who starts, whose captures stop
        type Case<'a> = (&'a str, Option<usize>, &'a [(i64, i64)], &'a [i64], &'a [bool], &'a [bool], &'a [usize]);
        let cases: &[Case] = &[
            ("no cap", None, &[(-1, 1)], &[-1, 0], &[], &[true, true], &[]),
            ("full of equals", Some(2), &[(0, 1), (0, 2)], &[0], &[], &[false], &[]),
            ("full, an equal and a lower one", Some(1), &[(1, 1)], &[1, 0], &[], &[false, false], &[]),
            ("the lowest, started last, stops", Some(3), &[(0, 10), (-1, 20), (-1, 30)], &[1], &[], &[true], &[2]),
            ("one capture stops for each", Some(2), &[(0, 1), (0, 2)], &[1, 1], &[], &[true, true], &[1, 0]),
            ("nothing left for the third", Some(2), &[(0, 1), (0, 2)], &[1, 1, 1], &[], &[true, true, false], &[1, 0]),
            ("the higher first", Some(1), &[(1, 1)], &[2, 0], &[], &[true, false], &[0]),
            ("free slots go by rank", Some(3), &[(0, 1)], &[-1, 1, 0], &[], &[false, true, true], &[]),
            ("a free slot, then the lower one's", Some(3), &[(0, 1), (-1, 2)], &[1, 1, 0], &[], &[true, true, false], &[1]),
            ("more run than the cap allows by now", Some(1), &[(0, 1), (-1, 2)], &[0], &[], &[false], &[1]),
            ("more run than the cap allows, nothing wants to", Some(1), &[(0, 1), (0, 3), (1, 2)], &[], &[], &[], &[0, 1]),
            ("one over the cap stops, then one for the higher one", Some(1), &[(0, 1), (0, 2)], &[1], &[], &[true], &[1, 0]),
            ("got no video: those over the cap leave it no slot", Some(1), &[(0, 1), (0, 2)], &[1], &[true], &[false], &[1]),
            ("got no video: stops nobody, the next one does", Some(2), &[(0, 1), (-1, 2)], &[1, 0], &[true, false], &[false, true], &[1]),
            ("got no video: after one that may well record", Some(3), &[(0, 1), (-1, 2)], &[1, -1], &[true, false], &[false, true], &[]),
            ("got no video: takes a slot left over", Some(4), &[(0, 1), (-1, 2)], &[1, -1], &[true, false], &[true, true], &[]),
        ];
        for (why, cap, running, wanting, no_video, starts, stops) in cases {
            let running: Vec<Slot> = running.iter().map(|&(rank, since)| Slot { rank, since }).collect();
            let expected = (starts.to_vec(), stops.to_vec());
            if no_video.is_empty() {
                assert_eq!(slots(*cap, &running, wanting), expected, "{why}");
                assert_eq!(slots_sparing(*cap, &running, wanting, &vec![false; wanting.len()]), expected, "{why}, sparing");
            } else {
                assert_eq!(slots_sparing(*cap, &running, wanting, no_video), expected, "{why}");
            }
        }
    }

    #[test]
    fn records_another_site_from_its_address_with_its_tool() {
        use crate::sites::Tool;
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:a', 'https://example.tv/a', 'streamlink', 'yt-dlp', 'A'),
                                                                   ('web:b', 'https://example.tv/b', 'yt-dlp', 'yt-dlp', 'B')",
        );
        // streamlink: the address, and nothing for one platform or another
        assert_eq!(crate::sites::capture(&s, "web:a"), Some((Tool::Streamlink, "https://example.tv/a".into())));
        let plain = Capture::Streamlink { target: "https://example.tv/a".into(), options: &[] };
        assert_eq!(services::capture(&s, "web:a", "1"), Some(plain));
        assert_eq!(streamlink_args(&s, "https://example.tv/a").unwrap(), ["--stdout"]);
        // yt-dlp: its own command, the stream on stdout
        assert_eq!(crate::sites::capture(&s, "web:b"), Some((Tool::YtDlp, "https://example.tv/b".into())));
        assert_eq!(services::capture(&s, "web:b", "1"), Some(Capture::YtDlp { address: "https://example.tv/b".into() }));
        let ytdlp = ytdlp_capture("https://example.tv/b", "720p");
        assert_eq!(ytdlp.as_std().get_program(), "yt-dlp");
        let args: Vec<String> = ytdlp.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, crate::sites::ytdlp_capture_args("https://example.tv/b", "720p"));
        // a site that is gone has nothing to record
        assert_eq!(services::capture(&s, "web:gone", "1"), None);
    }

    #[test]
    fn keeps_the_twitch_token_off_the_command_line() {
        let s = crate::test_state();
        let token = "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5";
        s.set_setting("oauth_token", token).unwrap();
        let args = streamlink_args(&s, "twitch.tv/vexa").unwrap();
        assert!(args.iter().all(|a| !a.contains(token)), "{args:?}");
        let config = PathBuf::from(&args[args.iter().rposition(|a| a == "--config").unwrap() + 1]);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), format!("twitch-api-header=Authorization=OAuth {token}\n"));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&config).unwrap().permissions()) & 0o777, 0o600);
        // nothing for the other services, nor without a token
        assert!(!streamlink_args(&s, "hls://example/x.m3u8").unwrap().contains(&"--config".to_string()));
        s.set_setting("oauth_token", "").unwrap();
        assert!(!streamlink_args(&s, "twitch.tv/vexa").unwrap().contains(&"--config".to_string()));
    }

    type Live = Arc<Mutex<Option<Vec<StreamInfo>>>>;

    fn stream(login: &str, id: &str) -> StreamInfo {
        StreamInfo {
            id: id.into(),
            user_id: "1".into(),
            user_login: login.into(),
            user_name: login.into(),
            title: "Title".into(),
            game_name: "Just Chatting".into(),
            started_at: "2026-11-01T10:00:00Z".into(),
            ..Default::default()
        }
    }

    /// A state whose Helix lists the streams behind the returned handle (`None`: it fails) and keeps a
    /// VOD of user 1's stream s1, and whose InnerTube answers from the fixtures. The download path is a
    /// file, so a recording is opened but its capture can't start.
    pub(crate) async fn mock(live: &[StreamInfo]) -> (St, Live) {
        let live: Live = Arc::new(Mutex::new(Some(live.to_vec())));
        let helix = live.clone();
        let app = axum::Router::new()
            .route("/twitch-id/oauth2/token", post(|| async { Json(json!({ "access_token": "t", "expires_in": 3600 })) }))
            .route(
                "/helix/streams",
                get(move || async move {
                    let data = helix.lock().unwrap().clone().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
                    Ok::<_, StatusCode>(Json(json!({ "data": data })))
                }),
            )
            .route(
                "/helix/videos",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let vod = json!({ "id": "v1", "stream_id": "s1", "created_at": "2026-11-01T10:00:00Z" });
                    Json(json!({ "data": if q["user_id"] == "1" { json!([vod]) } else { json!([]) } }))
                }),
            )
            .route(
                "/youtubei/v1/navigation/resolve_url",
                post(|Json(body): Json<Value>| async move {
                    let url = body["url"].as_str().unwrap_or_default().to_string();
                    let lives = [("UCSJ4gkVC6NrvII8umztf0Ow", "rFZHOHl-L8A"), ("UC1DCedRgGHBdm81E1llLhOQ", "Pw0wchRQJac")];
                    let video = lives.into_iter().find(|(channel, _)| url.contains(channel));
                    Json(video.map_or(json!({}), |(_, id)| json!({ "endpoint": { "watchEndpoint": { "videoId": id } } })))
                }),
            )
            .route(
                "/youtubei/v1/player",
                post(|Json(body): Json<Value>| async move {
                    match body["videoId"].as_str() {
                        Some("rFZHOHl-L8A") => Ok(Json(fixture("player_live.json"))),
                        Some("Pw0wchRQJac") => Ok(Json(fixture("player_members.json"))),
                        Some("WUTDiO_fXdE") => Ok(Json(fixture("player_upcoming.json"))),
                        _ => Err(StatusCode::NOT_FOUND),
                    }
                }),
            )
            .route("/youtubei/v1/updated_metadata", post(|| async { Json(json!({})) }));
        let s = crate::mock_state(&crate::test_serve(app).await);
        for (key, value) in [("client_id", "id"), ("client_secret", "secret")] {
            s.set_setting(key, value).unwrap();
        }
        (s, live)
    }

    #[tokio::test]
    async fn keeps_why_a_platform_could_not_be_polled() {
        let (s, live) = mock(&[]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('yt:UCxxxxxxxxxxxxxxxxxxxxxx', 'always', 'best')",
        );
        let twitch = || s.poll_errors.lock().unwrap().twitch.clone();
        tick(&s, None).await.unwrap();
        assert_eq!(twitch(), None);
        *live.lock().unwrap() = None;
        check(&s, "chan").await;
        assert_eq!(twitch(), None); // one channel's check
        let mut events = s.events.subscribe();
        let mut told = || std::iter::from_fn(|| events.try_recv().ok()).filter(|what| *what == "settings").count();
        tick(&s, None).await.unwrap();
        assert!(twitch().unwrap().starts_with("Twitch API error 500"), "{:?}", twitch());
        assert_eq!(told(), 1);
        tick(&s, None).await.unwrap();
        assert_eq!(told(), 0, "the same again is no news");
        assert_eq!(s.poll_errors.lock().unwrap().youtube, None);
        // nor does Kick's own poll say anything about it, with or without channels there
        tick_part(&s, None, Part::Kick(Instant::now())).await.unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kick:gone', 'always', 'best')");
        tick_part(&s, None, Part::Kick(Instant::now())).await.unwrap();
        assert!(twitch().is_some());
        assert_eq!(told(), 0);
        *live.lock().unwrap() = Some(vec![]);
        tick(&s, None).await.unwrap();
        assert_eq!((twitch(), told()), (None, 1));
        // nor does one stay when there is nothing left to check
        *live.lock().unwrap() = None;
        tick(&s, None).await.unwrap();
        seed(&s, "DELETE FROM schedules");
        tick(&s, None).await.unwrap();
        assert_eq!((twitch(), told()), (None, 2));
    }

    pub(crate) fn texts(s: &St, kind: &str) -> Vec<String> {
        crate::all(s, &format!("SELECT text FROM activity WHERE kind = '{kind}' ORDER BY id"))
    }

    #[tokio::test]
    async fn starts_recordings_of_scheduled_live_channels() {
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        // the form saves no limit as an empty one; chan's stream is wanted twice and recorded once
        s.set_setting("max_recordings", "").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('chan', 'current', 'best'),
                ('yt:UCSJ4gkVC6NrvII8umztf0Ow', 'always', 'best')",
        );
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules WHERE last_stream_id IS NULL"), 0);
        let db = s.db.lock().unwrap();
        let rows: Vec<(String, String, String, String)> = db
            .prepare("SELECT login, stream_id, title, error FROM history ORDER BY login")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!((rows[0].0.as_str(), rows[0].1.as_str(), rows[0].2.as_str()), ("chan", "s1", "Title"));
        assert_eq!((rows[1].0.as_str(), rows[1].1.as_str()), ("yt:UCSJ4gkVC6NrvII8umztf0Ow", "rFZHOHl-L8A"));
        assert!(rows.iter().all(|r| r.3.starts_with("Failed to start streamlink")), "{rows:?}");
        let counts: (i64, i64, i64) = db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM stream_events), (SELECT COUNT(*) FROM recording_parts), (SELECT COUNT(*) FROM gaps)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (2, 2, 0)); // a 24/7 stream's start is past YouTube's rewind window
    }

    #[tokio::test]
    async fn a_capture_that_cannot_start_says_so_once() {
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best')");
        tick(&s, None).await.unwrap();
        tick(&s, None).await.unwrap();
        let told = texts(&s, "recording_failed");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("chan: recording can't start, trying again at each poll. Failed to start streamlink"), "{told:?}");
    }

    #[tokio::test]
    async fn a_capture_that_cannot_go_on_leaves_one_gap() {
        // a share that is down for three polls: YouTube is asked for the segments of one gap, Twitch for one stretch
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best')");
        waiting_recording(&s);
        for _ in 0..3 {
            tick(&s, None).await.unwrap();
        }
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), 1);
        assert_eq!(one::<String>(&s, "SELECT group_concat(from_at || ':' || cause) FROM gaps"), "200:interrupted");
        assert!(tried(&s, 1));
    }

    #[tokio::test]
    async fn a_capture_that_cannot_go_on_waits_from_its_last_try() {
        // a share that is down for longer than the resume wait, then a poll that misses the stream
        let (s, live) = mock(&[stream("chan", "s1")]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1')");
        waiting_recording(&s);
        tick(&s, None).await.unwrap();
        *live.lock().unwrap() = Some(vec![]);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        // back with a new stream: the same recording goes on
        seed(&s, "UPDATE schedules SET kind = 'always'");
        *live.lock().unwrap() = Some(vec![stream("chan", "s2")]);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT group_concat(stream_id) FROM history"), "s2");
        // over for longer than the wait: saved
        *live.lock().unwrap() = Some(vec![]);
        seed(&s, "UPDATE gaps SET to_at = to_at - 301; UPDATE stream_events SET at = at - 301");
        tick(&s, None).await.unwrap();
        assert_ne!(one::<String>(&s, "SELECT status FROM history"), "recording");
    }

    #[tokio::test]
    async fn records_into_the_root_of_the_service_or_channel() {
        let (s, _) = mock(&[stream("chan", "s1"), stream("other", "s2"), stream("third", "s3")]).await;
        // roots below the download path, which is a file here: recordings are opened, captures can't start
        let download = std::path::PathBuf::from(s.setting("download_path").unwrap());
        let (twitch, chan) = (download.join("twitch"), download.join("chan"));
        s.set_setting("root_folders", &json!([twitch, chan]).to_string()).unwrap();
        let on = |root: &std::path::Path| crate::channels::Rules { root: Some(root.to_string_lossy().into_owned()), ..Default::default() };
        // Twitch's default root, one channel with its own, and one whose root is no longer in the list
        s.set_setting("rules_twitch", &serde_json::to_string(&on(&twitch)).unwrap()).unwrap();
        crate::set_rules(&s, "chan", &on(&chan));
        crate::set_rules(&s, "third", &on(&download.join("gone")));
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('other', 'always', 'best'), ('third', 'always', 'best')",
        );
        tick(&s, None).await.unwrap();
        let root_of = |login: &str| {
            let file = std::path::PathBuf::from(one::<String>(&s, &format!("SELECT file FROM history WHERE login = '{login}'")));
            [&chan, &twitch, &download].into_iter().find(|root| file.starts_with(root)).cloned()
        };
        // the root that is gone counts as unset: Twitch's default then
        assert_eq!((root_of("chan"), root_of("other"), root_of("third")), (Some(chan.clone()), Some(twitch.clone()), Some(twitch.clone())));

        // a recording that goes on is written where it began: that folder's disk is the one to have room, not the
        // disk of the root its channel has by now
        let began = one::<String>(&s, "SELECT file FROM history WHERE login = 'chan'");
        s.set_setting("root_folders", "[]").unwrap();
        assert_eq!(written_to(&s, "chan", &download), std::path::PathBuf::from(began));
        assert_eq!(written_to(&s, "nobody", &download), download);
    }

    #[tokio::test]
    async fn checks_one_channel_on_its_own() {
        let (s, _) = mock(&[stream("chan", "s1"), stream("other", "s2")]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('other', 'always', 'best')");
        check(&s, "chan").await;
        assert_eq!(one::<String>(&s, "SELECT group_concat(login) FROM history"), "chan");
        assert_eq!(one::<Option<String>>(&s, "SELECT last_stream_id FROM schedules WHERE login = 'other'"), None);
    }

    #[tokio::test]
    #[ignore = "runs streamlink"]
    async fn decides_one_poll_at_a_time() {
        // a live channel whose stream never answers: its capture keeps running
        let app = axum::Router::new()
            .route(
                "/api/v2/channels/{slug}",
                get(|headers: axum::http::HeaderMap| async move {
                    let mut channel = crate::kick::tests::json_fixture("channel_live.json");
                    channel["playback_url"] = json!(format!("http://{}/stalled.m3u8", headers["host"].to_str().unwrap()));
                    Json(channel)
                }),
            )
            .route("/stalled.m3u8", get(std::future::pending::<String>));
        let s = crate::mock_state(&crate::test_serve(app).await);
        let downloads = crate::test_dir("one-poll-at-a-time");
        s.set_setting("download_path", &downloads.to_string_lossy()).unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kick:xqc', 'always', 'best')");
        // the regular poll and the check of a channel just added, both sure nothing records it yet
        let (polled, ()) = tokio::join!(tick(&s, None), check(&s, "kick:xqc"));
        polled.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), 1);
        assert_eq!(s.recordings.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn starts_kick_channels_where_their_check_found_the_stream() {
        let s = crate::mock_state(&crate::test_serve(crate::kick::tests::site()).await);
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('kick:xqc', 'always', '720p'), ('kick:trainwreckstv', 'always', 'best')",
        );
        tick(&s, None).await.unwrap();
        let (login, stream, title, error): (String, String, String, String) =
            s.db.lock()
                .unwrap()
                .query_row("SELECT login, stream_id, title, error FROM history", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap();
        assert_eq!((login.as_str(), stream.as_str()), ("kick:xqc", "135685949"));
        assert!(title.contains("GTA V") && error.starts_with("Failed to start streamlink"), "{title} {error}");
        let Some(Capture::Streamlink { target, .. }) = services::capture(&s, "kick:xqc", &stream) else { panic!() };
        assert_eq!(target, "hls://http://127.0.0.1:9/live.m3u8");
        assert_eq!(head_gap(Platform::Kick, true, Some(0), 600), Some((0, 600))); // from the VOD afterwards
    }

    #[tokio::test]
    async fn removes_a_once_schedule_when_its_stream_is_over() {
        let (s, _) = mock(&[stream("other", "s2")]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1'), ('other', 'next', 'best', 's1');
             INSERT INTO history(login, stream_id, started_at, status) VALUES ('other', 's1', 100, 'done');",
        );
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 0);
        assert_eq!(
            texts(&s, "schedule_done"),
            ["chan: the stream ended without a recording, schedule removed", "other: next stream recorded, schedule removed"]
        );
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 1);
    }

    #[tokio::test]
    async fn resumes_a_paused_schedule_after_five_minutes_offline() {
        let (s, live) = mock(&[stream("chan", "s1")]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality, skip_stream_id, offline_since) VALUES ('chan', 'always', 'best', 's0', 123)");
        tick(&s, None).await.unwrap();
        assert_eq!(one::<Option<i64>>(&s, "SELECT offline_since FROM schedules"), None); // live again: the clock restarts
        *live.lock().unwrap() = Some(Vec::new());
        tick(&s, None).await.unwrap();
        assert!(one::<Option<i64>>(&s, "SELECT offline_since FROM schedules").is_some());
        seed(&s, &format!("UPDATE schedules SET offline_since = {}", now() - PAUSE_OFFLINE_SECS));
        tick(&s, None).await.unwrap();
        assert_eq!(one::<Option<String>>(&s, "SELECT skip_stream_id FROM schedules"), None);
        assert_eq!(texts(&s, "schedule_resumed"), ["chan: offline for 5 minutes, recording again"]);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
    }

    #[tokio::test]
    async fn a_channel_without_its_service_keeps_its_schedules() {
        let (s, live) = mock(&[stream("chan", "s1")]).await;
        // Twitch isn't asked for it: one name it doesn't take would fail the request for all
        *live.lock().unwrap() = None;
        let ended = now() - 3600;
        seed(
            &s,
            &format!(
                "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('zx:one', 'current', 'best', 's1'), ('zx:one', 'always', 'best', NULL),
                    ('zx:two', 'next', 'best', 's2'), ('zx:two', 'always', 'best', 's2');
                 INSERT INTO history(id, login, stream_id, file, started_at, status) VALUES
                    (1, 'zx:one', 's1', 'missing1', 100, 'recording'), (2, 'zx:two', 's2', 'missing2', 100, 'recording');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES
                    (1, 1, 'missing1/p1', 100, {ended}), (2, 1, 'missing2/p1', 100, {});",
                now() - 60
            ),
        );
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 4);
        until(|| one::<String>(&s, "SELECT status FROM history WHERE id = 1") != "recording").await;
        assert_eq!(one::<String>(&s, "SELECT status FROM history WHERE id = 2"), "recording");
        assert!(texts(&s, "schedule_done").is_empty());
    }

    #[tokio::test]
    async fn asks_twitch_only_for_its_own_channels() {
        let asked: Arc<Mutex<Vec<String>>> = Default::default();
        let log = asked.clone();
        let streams = get(move |axum::extract::RawQuery(query): axum::extract::RawQuery| async move {
            log.lock().unwrap().push(query.unwrap_or_default());
            Json(json!({ "data": [] }))
        });
        let app = axum::Router::new()
            .route("/twitch-id/oauth2/token", post(|| async { Json(json!({ "access_token": "t", "expires_in": 3600 })) }))
            .route("/helix/streams", streams);
        let s = crate::mock_state(&crate::test_serve(app).await);
        seed(
            &s,
            "INSERT INTO settings(key, value) VALUES ('client_id', 'id'), ('client_secret', 'secret');
             INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best'), ('zx:one', 'always', 'best')",
        );
        tick(&s, None).await.unwrap();
        assert_eq!(*asked.lock().unwrap(), ["first=100&user_login=vexa"]);
    }

    #[tokio::test]
    async fn saves_a_recording_no_schedule_wants_though_its_channel_cannot_be_checked() {
        let (s, live) = mock(&[]).await;
        *live.lock().unwrap() = None;
        // chan's schedule still wants its recording; other's was stopped between two parts
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1'),
                ('yt:UCxxxxxxxxxxxxxxxxxxxxxx', 'current', 'best', 'gone1234567');
             INSERT INTO history(id, login, stream_id, file, started_at, status) VALUES
                (1, 'chan', 's1', 'missing1', 100, 'recording'), (2, 'other', 's2', 'missing2', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES
                (1, 1, 'missing1/p1', 100, 200), (2, 1, 'missing2/p1', 100, 200);",
        );
        tick(&s, None).await.unwrap();
        until(|| one::<String>(&s, "SELECT status FROM history WHERE id = 2") == "failed").await;
        assert_eq!(one::<String>(&s, "SELECT error FROM history WHERE id = 2"), crate::finalize::NO_FOLDER);
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM history WHERE id = 2"), 200);
        assert_eq!(texts(&s, "recording_failed"), [format!("other: recording failed. {}", crate::finalize::NO_FOLDER)]);
        // nothing is decided about the channels that may still be live
        assert_eq!(one::<String>(&s, "SELECT status FROM history WHERE id = 1"), "recording");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 2);
    }

    #[test]
    fn a_channel_not_found_for_longer_than_a_recording_waits_is_gone() {
        let secs = Duration::from_secs;
        for (missing, wait, capturing, offline) in [
            (0, 300, false, false),
            (300, 300, false, false),
            (301, 300, false, true),
            (301, 600, false, false),
            (86400, 300, true, false), // its capture still gets the stream
            (0, 0, false, false),      // one answer is never enough
            (60, 0, false, true),
        ] {
            assert_eq!(gone(secs(missing), wait, capturing), offline, "{missing} {wait} {capturing}");
        }
    }

    #[tokio::test]
    async fn a_channel_not_found_for_long_is_offline_to_its_schedule_and_recording() {
        let s = crate::mock_state(&crate::test_serve(crate::kick::tests::site()).await);
        // the schedule claimed the stream its recording waits for, and Kick answers 404 for the channel
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('kick:gone', 'current', 'best', 's1');
             INSERT INTO history(id, login, stream_id, file, started_at, status)
                VALUES (1, 'kick:gone', 's1', 'missing1', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, 'missing1/p1', 100, 200);",
        );
        tick(&s, None).await.unwrap();
        // the first answer: unknown, nothing is decided
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        let long_ago = Instant::now().checked_sub(Duration::from_secs(301)).unwrap();
        s.kick.missing.0.lock().unwrap().insert("kick:gone".into(), long_ago);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 0);
        assert_ne!(one::<String>(&s, "SELECT status FROM history"), "recording");
    }

    #[tokio::test]
    async fn holds_back_starts_outside_plan_days_and_rules() {
        let (s, _) = mock(&[stream("a", "sa"), stream("b", "sb"), stream("c", "sc"), stream("d", "sd")]).await;
        seed(
            &s,
            &format!(
                r#"INSERT INTO schedules(login, kind, quality, plan) VALUES ('a', 'planned', 'best', '{{"dates": ["2000-01-01"]}}'),
                    ('b', 'planned', 'best', '{{"announced": true}}'), ('c', 'always', 'best', NULL), ('d', 'current', 'best', NULL);
                 INSERT INTO announced(login, start_at, title) VALUES ('b', {}, 'Announced');"#,
                now()
            ),
        );
        let chess = crate::channels::Rules { games: vec!["Chess".into()], ..Default::default() };
        for login in ["c", "d"] {
            crate::set_rules(&s, login, &chess);
        }
        tick(&s, None).await.unwrap();
        // b streams on a day it announced; d's "this stream" is explicit, so the category rule doesn't apply
        let db = s.db.lock().unwrap();
        let started: Vec<String> = crate::rows(&db, "SELECT login FROM history ORDER BY login");
        assert_eq!(started, ["b", "d"]);
    }

    #[tokio::test]
    async fn warns_once_about_members_streams_and_waits_for_scheduled_ones() {
        let (s, _) = mock(&[]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id, display_name) VALUES
                ('yt:UC1DCedRgGHBdm81E1llLhOQ', 'always', 'best', NULL, '@pekora'),
                ('yt:UCoMdktPbSTixAyNGwb-UYkQ', 'current', 'best', 'WUTDiO_fXdE', '@SkyNews')",
        );
        tick(&s, None).await.unwrap();
        tick(&s, None).await.unwrap();
        let warnings = texts(&s, "members_only");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("@pekora: \""), "{warnings:?}");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 2, "the scheduled stream's link is kept until it starts");
    }

    /// A capture of chan's stream s1 running as history entry 1; the receiver hears when it is stopped.
    fn capturing(s: &St) -> oneshot::Receiver<()> {
        capturing_as(s, "chan", 1, "s1", 100)
    }

    /// A capture of `login`'s stream `stream_id` running as history entry `id` since `since`.
    pub(crate) fn capturing_as(s: &St, login: &str, id: i64, stream_id: &str, since: i64) -> oneshot::Receiver<()> {
        crate::capturing_into(s, login, id, stream_id, since, PathBuf::new())
    }

    /// Chan's rules: titles with "VOD" are skipped, and a running recording pauses for them.
    fn pauses_for_vod(s: &St) {
        crate::set_rules(s, "chan", &Rules { exclude: vec!["VOD".into()], pause: Some(true), ..Default::default() });
    }

    /// History entry 1: chan's recording of stream s1, waiting to go on after its part ended; its folder is under a
    /// file, so its next capture can't start.
    fn waiting_recording(s: &St) {
        waiting_as(s, 1, "chan", "s1");
    }

    /// History entry `id`: `login`'s recording of `stream_id`, waiting like `waiting_recording`'s.
    fn waiting_as(s: &St, id: i64, login: &str, stream_id: &str) {
        let file = format!("{}/rec{id}", s.setting("download_path").unwrap());
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, stream_id, file, started_at, status) VALUES (?1, ?2, ?3, ?4, 100, 'recording')",
            params![id, login, stream_id, file],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (?1, 1, ?2, 100, 200)",
            params![id, format!("{file}/p1")],
        )
        .unwrap();
    }

    #[tokio::test]
    async fn notes_the_viewers_of_a_recording_waiting_between_parts() {
        let (s, _) = mock(&[StreamInfo { viewer_count: 146, ..stream("chan", "s1") }]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', 's1')");
        waiting_recording(&s);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT viewer_count FROM stream_events WHERE history_id = 1"), 146);
        // one no schedule wants any more is saved this tick, and gets none after its end
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        waiting_recording(&s);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stream_events"), 0);
    }

    #[tokio::test]
    async fn pauses_a_recording_once_its_title_has_a_word_its_rules_pause_for() {
        let (s, _) = mock(&[StreamInfo { title: "Switching to VOD, good night".into(), ..stream("chan", "s1") }]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', 's1'), ('chan', 'current', 'best', 's1');
             INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'chan', 's1', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'p1', 100);",
        );
        pauses_for_vod(&s);
        let mut stopped = capturing(&s);
        let pausing = |s: &St| s.recordings.lock().unwrap()[&1].pausing.clone();
        // "this stream" asked for it: it records on
        tick(&s, None).await.unwrap();
        assert_eq!(pausing(&s), None);
        // an every-stream schedule's: it records on for the run-out, so what is said about it is kept
        seed(&s, "DELETE FROM schedules WHERE kind = 'current'");
        tick(&s, None).await.unwrap();
        assert!(pausing(&s).is_some_and(|(at, word)| at > now() + 200 && word == "VOD"), "{:?}", pausing(&s));
        assert!(stopped.try_recv().is_err());
        // the run-out is over: the capture stops, and its recording waits, paused
        s.recordings.lock().unwrap().get_mut(&1).unwrap().pausing = Some((now(), "VOD".into()));
        tick(&s, None).await.unwrap();
        assert!(stopped.try_recv().is_ok());
        assert_eq!(one::<String>(&s, "SELECT paused_for FROM history"), "VOD");
        assert_eq!(texts(&s, "recording_paused"), ["chan: paused, title contains \"VOD\""]);
        assert!(s.recordings.lock().unwrap()[&1].kill.is_none(), "its task removes it once the capture has ended");
    }

    #[tokio::test]
    async fn holds_a_paused_recording_while_its_title_has_the_word_and_goes_on_after() {
        let (s, live) = mock(&[StreamInfo { title: "VOD of yesterday".into(), ..stream("chan", "s1") }]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', 's1')");
        pauses_for_vod(&s);
        // its capture broke during the run-out (or the server restarted): it stays paused, and says so once
        waiting_recording(&s);
        tick(&s, None).await.unwrap();
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), 1);
        assert_eq!(one::<String>(&s, "SELECT paused_for FROM history"), "VOD");
        assert_eq!(texts(&s, "recording_paused"), ["chan: paused, title contains \"VOD\""]);
        // the word is gone: the next part, after a gap the VOD doesn't fill
        *live.lock().unwrap() = Some(vec![stream("chan", "s1")]);
        tick(&s, None).await.unwrap();
        // the time before the word appeared is wanted, unlike the pause
        let causes: Vec<String> = crate::all(&s, "SELECT cause FROM gaps ORDER BY from_at");
        assert_eq!(causes, ["interrupted", "paused"]);
    }

    #[tokio::test]
    async fn a_broken_capture_goes_on_despite_a_word_nothing_pauses_for() {
        let skips = Rules { exclude: vec!["VOD".into()], ..Default::default() };
        for (why, schedules, rules) in [
            (
                "rules without the pause option and the plan decide when a stream starts",
                r#"('chan', 'planned', 'best', 's1', '{"dates": ["2000-01-01"]}')"#,
                Rules { games: vec!["Chess".into()], ..skips.clone() },
            ),
            (
                "\"this stream\" asked for it",
                "('chan', 'always', 'best', 's1', NULL), ('chan', 'current', 'best', 's1', NULL)",
                Rules { pause: Some(true), ..skips },
            ),
        ] {
            let (s, _) = mock(&[StreamInfo { title: "VOD of yesterday".into(), ..stream("chan", "s1") }]).await;
            seed(&s, &format!("INSERT INTO schedules(login, kind, quality, last_stream_id, plan) VALUES {schedules}"));
            crate::set_rules(&s, "chan", &rules);
            waiting_recording(&s);
            tick(&s, None).await.unwrap();
            assert!(tried(&s, 1), "{why}");
            assert_eq!(one::<String>(&s, "SELECT cause FROM gaps"), "interrupted", "{why}");
            assert_eq!(one::<Option<String>>(&s, "SELECT paused_for FROM history"), None, "{why}");
        }
    }

    fn history_id(s: &St, login: &str) -> i64 {
        one(s, &format!("SELECT id FROM history WHERE login = '{login}'"))
    }

    #[tokio::test]
    async fn the_cap_holds_a_third_stream_back_and_says_so_once() {
        let (s, live) = mock(&[stream("a", "sa"), stream("b", "sb"), stream("c", "sc")]).await;
        s.set_setting("max_recordings", "2").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('a', 'always', 'best'), ('b', 'always', 'best'), ('c', 'always', 'best')",
        );
        let logins = |s: &St| one::<String>(s, "SELECT group_concat(login) FROM (SELECT login FROM history ORDER BY login)");
        tick(&s, None).await.unwrap();
        assert_eq!(logins(&s), "a,b");
        assert_eq!(one::<Option<String>>(&s, "SELECT last_stream_id FROM schedules WHERE login = 'c'"), None);
        // their captures can't start here: as if they ran
        let (_a, _b) = (capturing_as(&s, "a", history_id(&s, "a"), "sa", 100), capturing_as(&s, "b", history_id(&s, "b"), "sb", 200));
        tick(&s, None).await.unwrap();
        assert_eq!(logins(&s), "a,b");
        assert_eq!(texts(&s, "limit"), ["Not recording c: the recording limit (2) is reached"]);
        // a's stream is over: its slot is c's
        s.recordings.lock().unwrap().remove(&history_id(&s, "a"));
        *live.lock().unwrap() = Some(vec![stream("b", "sb"), stream("c", "sc")]);
        tick(&s, None).await.unwrap();
        assert_eq!(logins(&s), "a,b,c");
        assert_eq!(one::<String>(&s, "SELECT last_stream_id FROM schedules WHERE login = 'c'"), "sc");
    }

    #[tokio::test]
    async fn a_higher_priority_takes_the_newest_low_slot() {
        let (s, _) = mock(&[stream("a", "sa"), stream("b", "sb"), stream("h", "sh")]).await;
        s.set_setting("max_recordings", "2").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('a', 'always', 'best', 'sa'), ('b', 'always', 'best', 'sb'),
                ('h', 'always', 'best', NULL);
             INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'a', 'sa', 100, 'recording'), (2, 'b', 'sb', 200, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'a/p1', 100), (2, 1, 'b/p1', 200);",
        );
        let high = crate::channels::Rules { priority: Some(1), ..Default::default() };
        crate::set_rules(&s, "h", &high);
        let (mut a, mut b) = (capturing_as(&s, "a", 1, "sa", 100), capturing_as(&s, "b", 2, "sb", 200));
        tick(&s, None).await.unwrap();
        assert!(a.try_recv().is_err() && b.try_recv().is_ok(), "b started last");
        assert!(one::<Option<i64>>(&s, "SELECT limited_at FROM history WHERE id = 2").is_some());
        assert_eq!(one::<String>(&s, "SELECT status FROM history WHERE id = 2"), "recording");
        assert_eq!(one::<String>(&s, "SELECT last_stream_id FROM schedules WHERE login = 'h'"), "sh");
        assert_eq!(texts(&s, "limit"), ["Stopped recording b for a channel with a higher priority"]);
        // b's capture has ended and h records: b waits, without a word more; a recording the cap keeps from going on
        // is marked as held back even when its capture broke on its own
        s.recordings.lock().unwrap().remove(&2);
        seed(&s, &format!("UPDATE recording_parts SET ended_at = {} WHERE history_id = 2; UPDATE history SET limited_at = NULL", now()));
        let _h = capturing_as(&s, "h", history_id(&s, "h"), "sh", now());
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE history_id = 2"), 1);
        assert!(one::<Option<i64>>(&s, "SELECT limited_at FROM history WHERE id = 2").is_some());
        assert_eq!(texts(&s, "limit").len(), 1);
    }

    #[test]
    fn says_that_a_recording_goes_where_the_earlier_ones_are_missing() {
        let s = crate::test_state();
        let root = crate::test_dir("drive");
        s.set_setting("download_path", &root.to_string_lossy()).unwrap();
        let said = || {
            seed(&s, "DELETE FROM activity");
            super::warn_of_disk(&s, "chan", "Chan", &root);
            texts(&s, "disk").iter().any(|text| {
                *text == format!("Chan: recording to {}, where the earlier recordings are missing. Is its drive connected?", root.display())
            })
        };
        assert!(!said(), "nothing was recorded there yet");
        crate::saved(&s, 1, "chan", 0, &root.join("old.mp4"));
        assert!(said());
        std::fs::write(root.join("old.mp4"), "video").unwrap();
        assert!(!said());
    }

    #[tokio::test]
    async fn lowering_the_cap_stops_the_captures_over_it() {
        let (s, _) = mock(&[stream("a", "sa"), stream("b", "sb"), stream("c", "sc")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('a', 'always', 'best', 'sa'), ('b', 'always', 'best', 'sb'),
                ('c', 'current', 'best', 'sc');
             INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'a', 'sa', 100, 'recording'),
                (2, 'b', 'sb', 200, 'recording'), (3, 'c', 'sc', 300, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'a/p1', 100), (2, 1, 'b/p1', 200), (3, 1, 'c/p1', 300);",
        );
        let [mut a, mut b, mut c] =
            [("a", 1, "sa", 100), ("b", 2, "sb", 200), ("c", 3, "sc", 300)].map(|(login, id, st, at)| capturing_as(&s, login, id, st, at));
        tick(&s, None).await.unwrap();
        assert!(a.try_recv().is_ok() && b.try_recv().is_ok());
        let held = "SELECT group_concat(id) FROM history WHERE status = 'recording' AND limited_at IS NOT NULL";
        assert_eq!(one::<Option<String>>(&s, held).as_deref(), Some("1,2"));
        let mut said = texts(&s, "limit");
        said.sort();
        assert_eq!(said, ["a", "b"].map(|name| format!("Not recording {name}: the recording limit (1) is reached")));
        // their captures have ended: both wait for the slot, and the one within the limit goes on
        s.recordings.lock().unwrap().retain(|id, _| *id == 3);
        seed(&s, &format!("UPDATE recording_parts SET ended_at = {} WHERE history_id < 3", now()));
        tick(&s, None).await.unwrap();
        assert!(c.try_recv().is_err(), "asked for as \"this stream\"");
        assert_eq!(one::<Option<String>>(&s, held).as_deref(), Some("1,2"));
        assert_eq!((one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), texts(&s, "limit").len()), (3, 2));
    }

    #[tokio::test]
    async fn this_stream_records_with_the_cap_full() {
        let (s, _) = mock(&[stream("chan", "s1"), stream("other", "s2")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', 's1'), ('other', 'current', 'best', 's2');
             INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'chan', 's1', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'p1', 100);",
        );
        // a high priority is still below an explicit "this stream"
        crate::set_rules(&s, "chan", &Rules { priority: Some(1), ..Default::default() });
        let mut stopped = capturing(&s);
        tick(&s, None).await.unwrap();
        assert!(stopped.try_recv().is_ok());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'other'"), 1);
    }

    /// Whether the waiting recording `id` was just to go on. Its capture can't start, so the part goes again and the gap
    /// before it runs up to now.
    fn tried(s: &St, id: i64) -> bool {
        one(s, &format!("SELECT EXISTS(SELECT 1 FROM gaps WHERE history_id = {id} AND to_at > {})", now() - 60))
    }

    #[tokio::test]
    async fn a_restart_resumes_what_was_recording() {
        let (s, live) = mock(&[stream("aa", "sa"), stream("bb", "sb"), stream("cc", "sc")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('aa', 'always', 'best'), ('bb', 'always', 'best'), ('cc', 'always', 'best')",
        );
        // after a restart nothing runs: bb was held back, cc was recording, aa is new
        waiting_as(&s, 1, "bb", "sb");
        waiting_as(&s, 2, "cc", "sc");
        seed(&s, "UPDATE history SET limited_at = 150 WHERE id = 1");
        tick(&s, None).await.unwrap();
        assert_eq!((tried(&s, 1), tried(&s, 2)), (false, true));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'aa'"), 0);
        // cc's stream is over (its capture couldn't start here anyway): the held bb goes on before aa, never recorded
        *live.lock().unwrap() = Some(vec![stream("aa", "sa"), stream("bb", "sb")]);
        tick(&s, None).await.unwrap();
        assert!(tried(&s, 1));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'aa'"), 0);
    }

    #[tokio::test]
    async fn a_pause_after_the_limit_keeps_its_own_gap() {
        // what held it back since its part ended at 200, when the word was there, and its gaps once that is gone
        for (why, before, word_at, expected) in [
            ("the limit stopped it", "limited_at = 200", 300, "200:interrupted,300:paused"),
            ("paused, held back once the word went at 300", "paused_for = 'VOD', limited_at = 300", 400, "200:paused,300:limit,400:paused"),
        ] {
            let vod = StreamInfo { title: "VOD of yesterday".into(), ..stream("chan", "s1") };
            let (s, live) = mock(&[vod]).await;
            seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', 's1')");
            pauses_for_vod(&s);
            waiting_recording(&s);
            seed(&s, &format!("UPDATE history SET {before}"));
            tick(&s, None).await.unwrap();
            // the gap up to that poll, had it been at `word_at`
            seed(&s, &format!("UPDATE gaps SET to_at = {word_at} WHERE to_at > {word_at}"));
            tick(&s, None).await.unwrap();
            *live.lock().unwrap() = Some(vec![stream("chan", "s1")]);
            tick(&s, None).await.unwrap();
            let gaps = "SELECT group_concat(from_at || ':' || cause) FROM (SELECT * FROM gaps ORDER BY from_at)";
            assert_eq!(one::<String>(&s, gaps), expected, "{why}");
        }
    }

    /// As if the streams the limit holds back were last seen over five minutes ago.
    fn gone_for_longer_than_the_wait(s: &St) {
        s.limited.lock().unwrap().values_mut().for_each(|seen| *seen -= 301);
    }

    #[tokio::test]
    async fn a_held_this_stream_that_ended_says_so() {
        let (s, live) = mock(&[stream("chan", "s1"), stream("other", "s2")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1'), ('other', 'current', 'best', 's2')",
        );
        let _other = capturing_as(&s, "other", 7, "s2", 100);
        tick(&s, None).await.unwrap();
        assert_eq!(texts(&s, "limit"), ["Not recording chan: the recording limit (1) is reached"]);
        // one poll without it says nothing yet; once it is gone for as long as a recording waits, it is over
        *live.lock().unwrap() = Some(vec![stream("other", "s2")]);
        tick(&s, None).await.unwrap();
        assert!(texts(&s, "schedule_done").is_empty());
        gone_for_longer_than_the_wait(&s);
        tick(&s, None).await.unwrap();
        assert_eq!(texts(&s, "schedule_done"), ["chan: the stream ended before a recording slot was free, schedule removed"]);
    }

    #[tokio::test]
    async fn a_check_counts_every_channels_captures() {
        let (s, _) = mock(&[stream("chan", "s1"), stream("other", "s2")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('other', 'always', 'best')");
        let _other = capturing_as(&s, "other", 7, "s2", 100);
        check(&s, "chan").await;
        check(&s, "chan").await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
        assert_eq!(texts(&s, "limit"), ["Not recording chan: the recording limit (1) is reached"]);
    }

    #[tokio::test]
    async fn a_channel_back_with_a_new_stream_keeps_its_slot() {
        let (s, _) = mock(&[stream("bb", "sb"), stream("zz", "sz2")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('bb', 'always', 'best'), ('zz', 'always', 'best')");
        // zz's stream ended a minute ago and it is live again with a new one: its recording goes on, before the held bb
        waiting_as(&s, 1, "bb", "sb");
        waiting_as(&s, 2, "zz", "sz1");
        seed(
            &s,
            &format!(
                "UPDATE history SET limited_at = 150 WHERE id = 1; UPDATE recording_parts SET ended_at = {} WHERE history_id = 2",
                now() - 60
            ),
        );
        tick(&s, None).await.unwrap();
        assert_eq!((tried(&s, 1), tried(&s, 2)), (false, true));
        assert_eq!(one::<String>(&s, "SELECT stream_id FROM history WHERE id = 2"), "sz2");
    }

    #[tokio::test]
    async fn a_channel_back_with_a_new_stream_that_loses_the_slot_is_held() {
        let (s, live) = mock(&[stream("bb", "sb"), stream("other", "so"), stream("zz", "sz2")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('bb', 'always', 'best'), ('other', 'always', 'best'), ('zz', 'always', 'best')",
        );
        // other records; bb is held since 150; zz's stream ended a minute ago and it is live again with a new one
        let _other = capturing_as(&s, "other", 7, "so", 100);
        waiting_as(&s, 1, "bb", "sb");
        waiting_as(&s, 2, "zz", "sz1");
        seed(
            &s,
            &format!(
                "UPDATE history SET limited_at = 150 WHERE id = 1; UPDATE recording_parts SET ended_at = {} WHERE history_id = 2",
                now() - 60
            ),
        );
        tick(&s, None).await.unwrap();
        assert!(one::<Option<i64>>(&s, "SELECT limited_at FROM history WHERE id = 2").is_some());
        // other's stream is over: the slot goes to bb, held longer
        s.recordings.lock().unwrap().clear();
        *live.lock().unwrap() = Some(vec![stream("bb", "sb"), stream("zz", "sz2")]);
        tick(&s, None).await.unwrap();
        assert_eq!((tried(&s, 1), tried(&s, 2)), (true, false));
    }

    #[tokio::test]
    async fn a_tick_that_polled_before_a_stream_was_over_starts_no_part() {
        let (s, _) = mock(&[]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('web:a', 'always', 'best');
             INSERT INTO sites(login, url, tool, judge, name, live_id, live_over)
             VALUES ('web:a', 'https://example.tv/a', 'streamlink', 'streamlink', 'A', '1000', 1)",
        );
        let k = Known::read(&s, None).unwrap();
        let start = |id: &str| {
            let stream = stream("web:a", id);
            let wanting = vec![Wanting { schedules: vec![&k.schedules[0]], stream: &stream, rank: 0, no_video: false }];
            start_within_limit(&s, wanting, &k, |_| false).unwrap().len()
        };
        assert_eq!(start("1000"), 0);
        assert_eq!(one::<Option<String>>(&s, "SELECT last_stream_id FROM schedules"), None);
        // stopped, or added again for another stream, since the tick decided
        for change in ["skip_stream_id = '2000'", "last_stream_id = '3000'"] {
            seed(&s, &format!("UPDATE schedules SET {change}"));
            assert_eq!(start("2000"), 0, "{change}");
            seed(&s, "UPDATE schedules SET skip_stream_id = NULL, last_stream_id = NULL");
        }
        assert_eq!(start("2000"), 1, "the site's next stream");
    }

    #[tokio::test]
    async fn a_site_is_decided_on_at_a_poll_interval_of_ten_minutes() {
        let s = crate::test_state();
        let live = stream("web:a", "1000");
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('web:a', 'always', 'best', '1000');
             INSERT INTO sites(login, url, tool, judge, name, live_id) VALUES ('web:a', 'https://example.tv/a', 'streamlink', 'streamlink', 'A', '1000')",
        );
        // its part ended mid-stream
        waiting_as(&s, 1, "web:a", "1000");
        // a poll whose last answer, the same as the next, is as old as the poll before
        let poll = async |last: Option<StreamInfo>| {
            let asked = std::time::Instant::now().checked_sub(Duration::from_secs(600)).unwrap();
            s.sites.answers.lock().unwrap().insert("web:a".into(), (asked, Ok(last)));
            tick(&s, None).await.unwrap();
        };
        crate::sites::tests::with_tools(&s, &[("streamlink", r#"{"plugin": "hls", "streams": {"live": {}}}"#, "", true)]);
        poll(Some(live)).await;
        until(|| tried(&s, 1)).await;
        // over for longer than it waits for the stream: saved
        seed(&s, "UPDATE recording_parts SET ended_at = 300; DELETE FROM gaps; DELETE FROM stream_events");
        crate::sites::tests::with_tools(&s, &[("streamlink", r#"{"plugin": "hls", "streams": {}}"#, "", true)]);
        poll(None).await;
        until(|| one::<String>(&s, "SELECT status FROM history") != "recording").await;
    }

    #[tokio::test]
    async fn a_stream_whose_disk_is_full_takes_no_slot() {
        let (s, _) = mock(&[]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('full', 'current', 'best')");
        let mut low = capturing_as(&s, "low", 7, "sl", 100);
        let k = Known::read(&s, None).unwrap();
        let stream = stream("full", "sf");
        let wanting = vec![Wanting { schedules: vec![&k.schedules[0]], stream: &stream, rank: MANUAL_RANK, no_video: false }];
        // `start` would refuse it: the capture it outranks records on
        let started = start_within_limit(&s, wanting, &k, |login| login == "full").unwrap();
        assert!(started.is_empty() && low.try_recv().is_err());
        assert_eq!(texts(&s, "disk"), ["full: not recording, the disk is almost full"]);
        assert!(texts(&s, "limit").is_empty());
        assert_eq!(one::<Option<String>>(&s, "SELECT last_stream_id FROM schedules"), None);
        // without a limit it isn't claimed either: a "next stream" would be used up by one that can't be recorded
        s.set_setting("max_recordings", "").unwrap();
        let k = Known::read(&s, None).unwrap();
        let wanting = vec![Wanting { schedules: vec![&k.schedules[0]], stream: &stream, rank: MANUAL_RANK, no_video: false }];
        assert!(start_within_limit(&s, wanting, &k, |_| true).unwrap().is_empty());
        assert_eq!(one::<Option<String>>(&s, "SELECT last_stream_id FROM schedules"), None);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
    }

    #[tokio::test]
    async fn a_restart_that_got_no_video_takes_only_a_free_slot() {
        let (s, live) = mock(&[stream("aa", "sa"), stream("low", "sl"), stream("zz", "sz")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('aa', 'always', 'best'), ('low', 'always', 'best'), ('zz', 'always', 'best')",
        );
        // zz's last restart, just now, got no video: dropped, its gap runs on past its last part
        waiting_as(&s, 1, "zz", "sz");
        seed(&s, &format!("INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, {}, 'interrupted')", now() - 100));
        // ranked above low, it still doesn't stop low's capture for another try
        crate::set_rules(&s, "zz", &Rules { priority: Some(1), ..Default::default() });
        let mut low = capturing_as(&s, "low", 7, "sl", 100);
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_err());
        assert!(!tried(&s, 1));
        // nor three polls after that try, where they are twenty minutes apart
        s.set_setting("poll_interval_secs", "1200").unwrap();
        seed(&s, &format!("UPDATE gaps SET to_at = {}", now() - 3600));
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_err());
        // low's stream is over: of two equals, the free slot goes to the new aa first
        crate::set_rules(&s, "zz", &Rules::default());
        s.recordings.lock().unwrap().clear();
        *live.lock().unwrap() = Some(vec![stream("aa", "sa"), stream("zz", "sz")]);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'aa'"), 1);
        assert!(!tried(&s, 1));
    }

    #[tokio::test]
    async fn a_stream_that_gets_no_video_gives_the_slot_back() {
        let (s, _) = mock(&[stream("bad", "sb"), stream("low", "sl")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('bad', 'always', 'best'), ('low', 'always', 'best')");
        crate::set_rules(&s, "bad", &Rules { priority: Some(1), ..Default::default() });
        waiting_as(&s, 1, "low", "sl");
        // bad ranks higher and takes low's slot, but its capture can't start
        let mut low = capturing_as(&s, "low", 1, "sl", 100);
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_ok());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE history_id = 2"), 1);
        // the next poll goes on with low
        s.recordings.lock().unwrap().clear();
        let later = |secs: i64| {
            seed(
                &s,
                &format!("UPDATE recording_parts SET started_at = started_at - {secs}, ended_at = ended_at - {secs} WHERE history_id = 2"),
            )
        };
        later(60);
        tick(&s, None).await.unwrap();
        assert!(tried(&s, 1));
        // bad gets another try once its last one is a while ago: its stream may be fine by now. As it never had video, that is
        // an hour
        let mut low = capturing_as(&s, "low", 1, "sl", 100);
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_err());
        later(600);
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_err());
        later(3000);
        tick(&s, None).await.unwrap();
        assert!(low.try_recv().is_ok());
    }

    #[tokio::test]
    async fn a_raid_ranks_as_the_channel_that_raided() {
        let (s, _) = mock(&[stream("high", "sh"), stream("bob", "sb")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        // low raided bob
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('high', 'always', 'best');
             INSERT INTO schedules(login, kind, quality, last_stream_id, raid_of) VALUES ('bob', 'current', 'best', 'sb', 'low');",
        );
        for (login, priority) in [("high", 1), ("low", -1)] {
            let rules = crate::channels::Rules { priority: Some(priority), ..Default::default() };
            crate::set_rules(&s, login, &rules);
        }
        let mut high = capturing_as(&s, "high", 7, "sh", 100);
        tick(&s, None).await.unwrap();
        assert!(high.try_recv().is_err());
        assert_eq!(texts(&s, "limit"), ["Not recording bob: the recording limit (1) is reached"]);
    }

    #[tokio::test]
    async fn a_held_recording_outlasts_a_missed_poll() {
        let (s, _) = mock(&[]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1')");
        // held since long after its part ended; its stream was seen half a minute ago, and is missing from this poll
        waiting_recording(&s);
        seed(&s, &format!("UPDATE history SET limited_at = 200; INSERT INTO stream_events(history_id, at) VALUES (1, {})", now() - 30));
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1, "nor is its \"this stream\" done");
        // the same while it is paused for its title
        seed(&s, "UPDATE history SET limited_at = NULL, paused_for = 'VOD'; UPDATE schedules SET kind = 'always'");
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        // or while nothing starts because its disk is full
        seed(&s, "UPDATE history SET paused_for = NULL; UPDATE schedules SET kind = 'current'");
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        // but not for a sight dated ahead of now, by a clock that was set back since: it was last seen at 400
        seed(
            &s,
            &format!(
                "UPDATE history SET limited_at = 200; UPDATE stream_events SET at = {}; INSERT INTO stream_events(history_id, at) VALUES (1, 400)",
                now() + 3600
            ),
        );
        tick(&s, None).await.unwrap();
        assert_ne!(one::<String>(&s, "SELECT status FROM history"), "recording");
        // the time from its last part on is fetched from the VOD, and counts
        assert_eq!(one::<String>(&s, "SELECT group_concat(from_at || '-' || to_at || ' ' || cause) FROM gaps"), "200-400 limit");
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM history"), 400);
    }

    #[tokio::test]
    async fn a_check_while_a_recording_is_held_leaves_the_slot_to_the_poll() {
        let (s, _) = mock(&[stream("chan", "s1"), stream("zz", "sz")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('zz', 'always', 'best')");
        // zz is held since 150, and the capture it waited for has ended; chan goes live
        waiting_as(&s, 1, "zz", "sz");
        seed(&s, "UPDATE history SET limited_at = 150");
        // the check starts nothing and wakes the poll loop
        check(&s, "chan").await;
        assert!(s.recordings.lock().unwrap().is_empty());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules WHERE last_stream_id IS NOT NULL"), 0);
        assert!(tokio::time::timeout(Duration::ZERO, s.wake.notified()).await.is_ok());
        // whose poll gives the slot to zz, held, though chan comes first by name
        tick(&s, None).await.unwrap();
        assert!(tried(&s, 1));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'chan'"), 0);
    }

    #[tokio::test]
    async fn a_capture_the_limit_stopped_before_its_video_keeps_its_turn() {
        let (s, _) = mock(&[stream("aa", "sa"), stream("zz", "sz")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('aa', 'always', 'best'), ('zz', 'always', 'best')");
        // the limit stopped zz's capture at 150, before its first segment: the part that ended then has an empty folder
        let part = crate::test_dir("limit-stopped-before-video");
        waiting_as(&s, 1, "zz", "sz");
        crate::exec(&s, "UPDATE recording_parts SET dir = ?1", [part.to_string_lossy()]);
        seed(&s, "UPDATE history SET limited_at = 150");
        // a slot is free: held zz comes before the new aa
        tick(&s, None).await.unwrap();
        assert!(tried(&s, 1));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'aa'"), 0);
    }

    #[tokio::test]
    async fn a_held_stream_that_ended_holds_nothing_back() {
        let (s, live) = mock(&[stream("chan", "s1"), stream("other", "so")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('other', 'always', 'best'), ('third', 'always', 'best');
             INSERT INTO history(id, login, stream_id, started_at, status) VALUES (7, 'other', 'so', 100, 'recording');",
        );
        let _other = capturing_as(&s, "other", 7, "so", 100);
        let noted = |s: &St| one::<i64>(s, "SELECT COUNT(*) FROM stream_events WHERE history_id = 7");
        // held while live, said once
        tick(&s, None).await.unwrap();
        tick(&s, None).await.unwrap();
        assert_eq!(texts(&s, "limit"), ["Not recording chan: the recording limit (1) is reached"]);
        // its stream is over: nothing is held any more
        *live.lock().unwrap() = Some(vec![stream("other", "so")]);
        gone_for_longer_than_the_wait(&s);
        tick(&s, None).await.unwrap();
        assert!(!anything_held(&s));
        // so a check of a channel looks at that channel alone: other's capture isn't polled with it
        let before = noted(&s);
        *live.lock().unwrap() = Some(vec![stream("other", "so"), stream("third", "s3")]);
        check(&s, "third").await;
        assert_eq!(noted(&s), before);
        assert_eq!(texts(&s, "limit").len(), 2, "third is held back");
    }

    #[tokio::test]
    async fn two_videos_of_one_youtube_channel_take_two_slots() {
        const KEY: &str = "yt:UCSJ4gkVC6NrvII8umztf0Ow";
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        s.set_setting("max_recordings", "2").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best')");
        let (_one, _two) = (capturing_as(&s, KEY, 1, "video1", 100), capturing_as(&s, KEY, 2, "video2", 200));
        tick(&s, None).await.unwrap();
        assert_eq!(texts(&s, "limit"), ["Not recording chan: the recording limit (2) is reached"]);
        s.set_setting("max_recordings", "3").unwrap();
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'chan'"), 1);
    }

    #[tokio::test]
    async fn a_stream_held_from_its_start_fetches_it_when_it_starts_late() {
        let went_live = now() - 600;
        let late = StreamInfo { started_at: jiff::Timestamp::from_second(went_live).unwrap().to_string(), ..stream("chan", "s1") };
        let (s, live) = mock(&[late.clone(), stream("other", "so")]).await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('other', 'always', 'best')");
        let from_start = crate::channels::Rules { from_start: Some(true), ..Default::default() };
        crate::set_rules(&s, "chan", &from_start);
        let _other = capturing_as(&s, "other", 7, "so", 100);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
        // other's stream is over: chan starts, its start up to now a gap the VOD fills
        s.recordings.lock().unwrap().clear();
        *live.lock().unwrap() = Some(vec![late]);
        tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT cause FROM gaps"), "head");
        assert_eq!(one::<i64>(&s, "SELECT from_at FROM gaps"), went_live);
    }

    #[test]
    fn gaps_never_run_backwards() {
        let db = db::test_db();
        db.execute("INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 500, 'limit')", []).unwrap();
        // a stream last seen a moment before a restart's gap ended
        gap_until(&db, 1, 200, 450, "limit", None).unwrap();
        gap_until(&db, 1, 200, 450, "paused", None).unwrap();
        let gaps: String =
            db.query_row("SELECT group_concat(from_at || '-' || to_at || ':' || cause) FROM gaps", [], |r| r.get(0)).unwrap();
        assert_eq!(gaps, "200-500:limit");
    }

    #[tokio::test]
    async fn notes_what_a_running_recording_shows() {
        let (s, _) = mock(&[stream("chan", "s1")]).await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best');
             INSERT INTO history(id, login, stream_id, title, started_at, status) VALUES (1, 'chan', 's1', '', 100, 'recording');",
        );
        let _stopped = capturing(&s);
        let mut updates = s.events.subscribe();
        tick(&s, None).await.unwrap();
        assert_eq!(updates.try_recv().unwrap(), "recordings");
        assert_eq!(updates.try_recv().unwrap(), "history");
        assert_eq!(one::<String>(&s, "SELECT title FROM history"), "Title"); // started on EventSub's word, without one
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stream_events WHERE history_id = 1"), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 1, "no second capture");
    }

    #[tokio::test]
    async fn a_schedule_changed_while_the_platforms_answer_is_left_to_the_next_poll() {
        let all = "SELECT group_concat(kind || ' ' || COALESCE(last_stream_id, '-') || ' ' || COALESCE(skip_stream_id, '-')) FROM schedules
                   WHERE login = 'chan'";
        for (before, change, after) in [
            // "next stream" asked for again, now that s1 is on
            ("('chan', 'next', 'best', NULL)", "UPDATE schedules SET skip_stream_id = 's1'", "next - s1"),
            // "this stream" moved to another one, which the answer on its way doesn't have
            ("('chan', 'current', 'best', 's1')", "UPDATE schedules SET last_stream_id = 's2'", "current s2 -"),
            // a channel nobody asked about
            (
                "('other', 'always', 'best', NULL)",
                "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's2')",
                "current s2 -",
            ),
        ] {
            let (s, _) = mock(&[stream("chan", "s1")]).await;
            seed(&s, &format!("INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES {before}"));
            // the tick has read the schedules and waits for Twitch when they change
            let (polled, ()) = tokio::join!(biased; tick(&s, None), async { seed(&s, change) });
            polled.unwrap();
            assert_eq!(one::<String>(&s, all), after, "{change}");
            assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0, "{change}");
        }
    }

    #[tokio::test]
    async fn waits_for_a_capture_that_ended_during_the_poll() {
        let (s, _) = mock(&[]).await;
        // its capture is gone from the map, but `run` hasn't closed the part yet
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's0');
             INSERT INTO history(id, login, stream_id, file, started_at, status) VALUES (1, 'chan', 's0', 'missing', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'missing/p1', 100);",
        );
        tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1, "the stream may come back within the resume wait");
        assert!(!claim_finalize(&s, 1), "not while a part is open");
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
    }

    #[tokio::test]
    async fn polls_right_away_when_started() {
        let (s, _) = mock(&[]).await;
        seed(&s, "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'current', 'best', 's1')");
        let poller = tokio::spawn(poll_loop(s.clone()));
        until(|| one::<i64>(&s, "SELECT COUNT(*) FROM schedules") == 0).await;
        poller.abort();
        *s.token.lock().await = None;
        tick(&s, None).await.unwrap(); // nothing to look at: no requests
        assert!(s.token.lock().await.is_none());
    }

    /// A state as `mock`'s, with chan live on Twitch, whose Kick answers a request once the semaphore has a permit for it;
    /// the most requests Kick had at once, and how many in all.
    async fn slow_kick() -> (St, Arc<tokio::sync::Semaphore>, Arc<Mutex<(usize, usize)>>) {
        let (answers, asked) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::new(Mutex::new((0, 0))));
        let (turn, log, open) = (answers.clone(), asked.clone(), Arc::new(Mutex::new(0)));
        let answer = get(move |slug: axum::extract::Path<String>| async move {
            {
                let (mut open, mut log) = (open.lock().unwrap(), log.lock().unwrap());
                *open += 1;
                *log = (log.0.max(*open), log.1 + 1);
            }
            turn.acquire().await.unwrap().forget();
            *open.lock().unwrap() -= 1;
            crate::kick::tests::channel_answer(slug).await
        });
        let (mut s, _) = mock(&[stream("chan", "s1")]).await;
        let kick = crate::test_serve(axum::Router::new().route("/api/v2/channels/{slug}", answer)).await;
        Arc::get_mut(&mut s).unwrap().urls.kick = kick;
        (s, answers, asked)
    }

    #[tokio::test]
    async fn the_other_platforms_do_not_wait_for_kick() {
        let (s, answers, asked) = slow_kick().await;
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id) VALUES ('chan', 'always', 'best', NULL), ('kick:xqc', 'always', 'best', NULL),
                ('kick:trainwreckstv', 'current', 'best', 's0')",
        );
        let poller = tokio::spawn(poll_loop(s.clone()));
        let recorded = || one::<Option<String>>(&s, "SELECT group_concat(login) FROM (SELECT login FROM history ORDER BY login)");
        let started = until(|| recorded().as_deref() == Some("chan"));
        tokio::time::timeout(Duration::from_secs(10), started).await.expect("the poll waited for Kick");
        // Kick's channels are unknown until their answers are in, not offline: the "this stream" of one stays
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 3);
        // settings saved while Kick is being asked: it is asked once more after, however often the others are
        for _ in 0..3 {
            s.wake.notify_one();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        answers.add_permits(2);
        until(|| recorded().as_deref() == Some("chan,kick:xqc")).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 2);
        answers.add_permits(10);
        until(|| asked.lock().unwrap().1 == 3).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        poller.abort();
        assert_eq!(*asked.lock().unwrap(), (1, 3));
    }

    #[tokio::test]
    async fn a_slot_is_given_out_once_kick_has_answered_too() {
        let (s, answers, _) = slow_kick().await;
        s.set_setting("max_recordings", "1").unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('chan', 'always', 'best'), ('kick:xqc', 'always', 'best')");
        // a restart ended xqc's capture, whose slot is still its own
        waiting_as(&s, 1, "kick:xqc", "135685949");
        let poller = tokio::spawn(poll_loop(s.clone()));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'chan'"), 0, "Kick hasn't answered yet");
        answers.add_permits(1);
        until(|| texts(&s, "limit") == ["Not recording chan: the recording limit (1) is reached"]).await;
        poller.abort();
        assert!(tried(&s, 1));
    }

    #[tokio::test]
    async fn one_poll_at_a_time_asks_kick_about_every_channel() {
        let (s, answers, asked) = slow_kick().await;
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kick:xqc', 'always', 'best')");
        // a recording limit is set while Kick is polled on its own
        let let_go = async {
            until(|| asked.lock().unwrap().1 > 0).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            answers.add_permits(2);
        };
        let (alone, all, ()) = tokio::join!(tick_part(&s, None, Part::Kick(Instant::now())), tick(&s, None), let_go);
        assert!(alone.is_ok() && all.is_ok());
        assert_eq!(*asked.lock().unwrap(), (1, 2));
    }

    #[tokio::test]
    async fn marks_the_segments_a_gap_misses() {
        let s = crate::test_state();
        // no video id: the fetch this sets off gives up at once instead of asking YouTube
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', 100, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, last_seq) VALUES (1, 1, 'p1', 100, 200, NULL), (1, 2, 'p2', 260, NULL, NULL);
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 50, 100, 'head'), (1, 200, 260, 'interrupted');",
        );
        first_segment(&s, 1, Path::new("p1"), 10);
        seed(&s, "UPDATE recording_parts SET last_seq = 41 WHERE idx = 1");
        first_segment(&s, 1, Path::new("p2"), 50);
        let db = s.db.lock().unwrap();
        let gaps: Vec<(i64, i64)> = db
            .prepare("SELECT from_seq, to_seq FROM gaps ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(gaps, [(0, 10), (42, 50)]);
        let firsts: Vec<i64> = crate::rows(&db, "SELECT first_seq FROM recording_parts ORDER BY idx");
        assert_eq!(firsts, [10, 50]);
    }

    #[tokio::test]
    async fn a_gap_begins_where_the_part_before_it_noted_its_last_segment() {
        let whole = |n: i64| format!("{n:019}");
        // what its folder has, what the database has, and the gap after it
        for (why, noted, saved, expected) in [
            ("ended or killed", Some(whole(41)), "NULL", "42-50"),
            ("after a power cut, older than the video: some of it twice, none left out", Some(whole(35)), "NULL", "36-50"),
            ("recorded by 0.2.0", None, "41", "42-50"),
            ("recorded by an older version in the folder of a part that was dropped", Some(whole(35)), "41", "42-50"),
            ("lost", None, "NULL", "unknown"),
            ("empty", Some(String::new()), "NULL", "unknown"),
            ("half of it", Some("0000000000".into()), "NULL", "unknown"),
        ] {
            let s = crate::test_state();
            let dir = crate::test_dir("noted");
            let _ = std::fs::remove_dir_all(dir.join("p1"));
            std::fs::create_dir_all(dir.join("p1")).unwrap();
            if let Some(noted) = noted {
                std::fs::write(dir.join("p1/last_seq"), noted).unwrap();
            }
            // no video id: the fetch this sets off gives up at once instead of asking YouTube
            seed(
                &s,
                &format!(
                    "INSERT INTO history(id, login, started_at, status) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', 100, 'recording');
                     INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, first_seq, last_seq)
                        VALUES (1, 1, '{d}/p1', 100, 200, 10, {saved}), (1, 2, '{d}/p2', 260, NULL, NULL, NULL);
                     INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 260, 'interrupted');",
                    d = dir.display()
                ),
            );
            first_segment(&s, 1, Path::new(&format!("{}/p2", dir.display())), 50);
            assert_eq!(one::<String>(&s, "SELECT COALESCE(from_seq || '-' || to_seq, 'unknown') FROM gaps"), expected, "{why}");
        }
    }

    #[tokio::test]
    async fn a_killed_server_finds_the_last_segment_once_the_drive_is_there() {
        for mounted in [true, false] {
            let s = crate::test_state();
            let (dir, away) = (crate::test_path("killed").join("rec"), crate::test_path("killed").join("away"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("p1")).unwrap();
            std::fs::write(dir.join("p1/seg00000.ts"), "x").unwrap();
            capture::note_last_segment(&dir.join("p1"), 41).unwrap();
            // no video id: the fetch this sets off gives up at once instead of asking YouTube
            seed(
                &s,
                &format!(
                    "INSERT INTO history(id, login, file, started_at, status) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', '{d}', 100, 'recording');
                     INSERT INTO recording_parts(history_id, idx, dir, started_at, first_seq) VALUES (1, 1, '{d}/p1', 100, 10);",
                    d = dir.display()
                ),
            );
            if !mounted {
                std::fs::rename(&dir, &away).unwrap();
            }
            crate::finalize::leftovers(&s);
            if !mounted {
                std::fs::rename(&away, &dir).unwrap();
            }
            seed(
                &s,
                "INSERT INTO gaps(history_id, from_at, to_at, cause) SELECT 1, ended_at, ended_at + 60, 'interrupted' FROM recording_parts;
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) SELECT 1, 2, 'p2', ended_at + 60 FROM recording_parts",
            );
            first_segment(&s, 1, Path::new("p2"), 50);
            let gap = one::<String>(&s, "SELECT COALESCE(from_seq || '-' || to_seq, 'unknown') FROM gaps");
            assert_eq!(gap, "42-50", "mounted: {mounted}");
        }
    }

    #[tokio::test]
    async fn a_missed_start_runs_on_past_a_first_part_that_got_no_video() {
        // the part that got none (100 to 130), and the one after it: once with the first having had video, but not known to
        // which segment
        for (first_seq, expected) in [("NULL", "50-160:head:0-60"), ("10", "50-100:head:?,100-160:interrupted:?")] {
            let s = crate::test_state();
            // no video id: the fetch this sets off gives up at once instead of asking YouTube
            seed(
                &s,
                &format!(
                    "INSERT INTO history(id, login, started_at, status) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', 100, 'recording');
                     INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, first_seq)
                        VALUES (1, 1, 'p1', 100, 130, {first_seq}), (1, 2, 'p2', 160, NULL, NULL);
                     INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 50, 100, 'head'), (1, 100, 160, 'interrupted');"
                ),
            );
            first_segment(&s, 1, Path::new("p2"), 60);
            let gaps: String = one(
                &s,
                "SELECT group_concat(from_at || '-' || to_at || ':' || cause || ':' || COALESCE(from_seq || '-' || to_seq, '?')) FROM gaps",
            );
            assert_eq!(gaps, expected);
        }
    }

    #[tokio::test]
    async fn a_recording_held_back_goes_on_after_the_gaps_it_has() {
        const KEY: &str = "yt:UCSJ4gkVC6NrvII8umztf0Ow";
        // what happened after its part (100 to 200, segments up to 41); the gaps then, as `from:cause:segments`
        for (why, before, expected) in [
            ("held back from 300: one gap from the part's end", "UPDATE history SET limited_at = 300", "200:limit:42-60"),
            // where the limit's gap begins among the segments isn't known, so it stays a gap, and the pause isn't fetched
            (
                "paused for its title before",
                "UPDATE history SET limited_at = 300, paused_for = 'VOD'",
                "200:paused:not numbered,300:limit:not numbered",
            ),
            (
                "a restart that got no video, then the limit",
                "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 250, 'interrupted'); UPDATE history SET limited_at = 260",
                "200:limit:42-60",
            ),
            (
                "the first part after the limit's hold got no video",
                "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 250, 'limit')",
                "200:limit:42-60",
            ),
        ] {
            let (s, _) = mock(&[]).await;
            seed(&s, &format!("INSERT INTO schedules(login, kind, quality) VALUES ('{KEY}', 'always', 'best')"));
            waiting_as(&s, 1, KEY, "rFZHOHl-L8A");
            seed(&s, &format!("UPDATE recording_parts SET last_seq = 41; {before}"));
            tick(&s, None).await.unwrap();
            assert_eq!(one::<Option<i64>>(&s, "SELECT limited_at FROM history"), None, "{why}");
            // No video id: the fetch this sets off gives up at once instead of asking YouTube. The part can't start here and is
            // gone again: as if it had.
            seed(
                &s,
                "UPDATE history SET stream_id = NULL;
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) SELECT 1, 2, 'p2', MAX(to_at) FROM gaps",
            );
            first_segment(&s, 1, Path::new("p2"), 60);
            let gaps =
                "SELECT group_concat(from_at || ':' || cause || ':' || COALESCE(from_seq || '-' || to_seq, 'not numbered')) FROM gaps";
            assert_eq!(one::<String>(&s, gaps), expected, "{why}");
        }
    }

    #[test]
    fn warns_about_the_disk_once_an_hour() {
        let s = crate::test_state();
        disk_warning(&s, "chan", "Chan: recording, but less than 20 GB are free");
        disk_warning(&s, "chan", "Chan: recording, but less than 20 GB are free");
        disk_warning(&s, "other", "Other: not recording, the disk is almost full");
        assert_eq!(texts(&s, "disk").len(), 2);
    }

    #[test]
    fn reads_the_poll_interval() {
        let s = crate::test_state();
        assert_eq!(poll_interval(&s), 60);
        s.set_setting("poll_interval_secs", "15").unwrap();
        assert_eq!(poll_interval(&s), 15);
        s.set_setting("poll_interval_secs", "soon").unwrap();
        assert_eq!(poll_interval(&s), 60);
    }

    #[test]
    fn decides_what_a_late_start_fetches() {
        use crate::Platform::{Other, Twitch, YouTube};
        let now = 1_000_000;
        assert_eq!(super::head_gap(YouTube, true, Some(now - 600), now), Some((now - 600, now)));
        assert_eq!(super::head_gap(YouTube, false, Some(now - 600), now), None); // rule off
        assert_eq!(super::head_gap(YouTube, true, Some(now - 1), now), None); // noticed right away
        assert_eq!(super::head_gap(YouTube, true, Some(now - 13 * 3600), now), None); // past the rewind window (24/7)
        assert_eq!(super::head_gap(Twitch, true, Some(now - 13 * 3600), now), Some((now - 13 * 3600, now))); // the VOD has it
        assert_eq!(super::head_gap(YouTube, true, None, now), None);
        assert_eq!(super::head_gap(Other, true, Some(now - 600), now), None); // nothing to fetch it from
    }

    #[test]
    fn counts_a_paused_channel_as_live() {
        assert!(super::pause_live(false, &["s2"], "s1")); // Twitch: a restart gets a new id, still the same pause
        assert!(!super::pause_live(false, &[], "s1"));
        assert!(!super::pause_live(true, &["s2"], "s1")); // YouTube: another video (a 24/7 stream) doesn't hold it
        assert!(super::pause_live(true, &["s2", "s1"], "s1"));
    }

    #[test]
    fn picks_the_stream_a_schedule_looks_at() {
        let stream = |id: &str, started_at: &str| StreamInfo { id: id.into(), started_at: started_at.into(), ..Default::default() };
        let id = |live: &[StreamInfo], claimed| pick(live, claimed).map(|st| st.id.clone());
        let (s1, s2) = (stream("s1", "2026-10-31T18:00:00Z"), stream("s2", "2026-10-31T20:00:00Z"));
        assert_eq!(id(&[], None), None);
        assert_eq!(id(std::slice::from_ref(&s1), None).as_deref(), Some("s1")); // Twitch: the one stream
        assert_eq!(id(std::slice::from_ref(&s1), Some("s0")).as_deref(), Some("s1"));
        assert_eq!(id(&[s1.clone(), s2.clone()], None).as_deref(), Some("s2")); // the newest
        assert_eq!(id(&[s1.clone(), s2.clone()], Some("s1")).as_deref(), Some("s1")); // its claim while live
        assert_eq!(id(&[s1, s2], Some("s0")).as_deref(), Some("s2")); // the claimed one ended
    }

    #[test]
    fn decides_poll_actions() {
        // (once, last, skip, live, recording)
        assert_eq!(decide(false, None, None, Some("s1"), true, false), Nothing);
        assert_eq!(decide(true, Some("s1"), None, Some("s1"), true, false), Nothing);
        // always: record whatever is live, never done
        assert_eq!(decide(false, None, None, Some("s1"), false, false), Start);
        assert_eq!(decide(false, Some("s1"), None, Some("s2"), false, false), Start);
        assert_eq!(decide(false, Some("s1"), None, None, false, false), Nothing);
        // once: record, restart after crash on same stream, done when that stream is over
        assert_eq!(decide(true, None, None, Some("s1"), false, false), Start);
        assert_eq!(decide(true, Some("s1"), None, Some("s1"), false, false), Start);
        assert_eq!(decide(true, Some("s1"), None, Some("s2"), false, false), Done);
        assert_eq!(decide(true, Some("s1"), None, None, false, false), Done);
        assert_eq!(decide(true, None, None, None, false, false), Nothing);
        // "all streams" stopped by user (skip set = paused): record nothing while paused
        assert_eq!(decide(false, None, Some("s1"), Some("s1"), false, false), Nothing);
        assert_eq!(decide(false, None, Some("s1"), Some("s2"), false, false), Nothing);
        // "next" skipping the stream that was live when scheduled
        assert_eq!(decide(true, None, Some("s1"), Some("s1"), false, false), Nothing);
        assert_eq!(decide(true, None, Some("s1"), None, false, false), Nothing);
        assert_eq!(decide(true, None, Some("s1"), Some("s2"), false, false), Start);
        // its recording waits for the stream to come back: "this stream" isn't done yet, and goes on with a new one
        assert_eq!(decide(true, Some("s1"), None, None, false, true), Nothing);
        assert_eq!(decide(true, Some("s1"), None, Some("s2"), false, true), Start);
        assert_eq!(decide(false, Some("s1"), None, Some("s2"), false, true), Start);
    }

    #[test]
    fn matches_schedules_to_recording() {
        // (once, last, skip, recorded stream)
        assert!(wants(true, Some("s1"), None, "s1")); // current stream
        assert!(!wants(true, Some("s0"), None, "s1")); // current, but another stream
        assert!(!wants(true, None, Some("s1"), "s1")); // next, skipping the running stream
        assert!(wants(true, Some("s1"), Some("s0"), "s1")); // next, claimed this stream
        assert!(!wants(true, None, None, "s1")); // next, not claimed yet (e.g. an older recording still draining)
        assert!(wants(false, None, None, "s1")); // all streams
        assert!(!wants(false, None, Some("s0"), "s1")); // all streams, paused
    }

    #[test]
    fn pauses_for_a_word_in_the_title_after_its_run_out() {
        let t = 1_000;
        let vod = |at| Some((at, "VOD".to_string()));
        assert_eq!(run_out(Some("VOD"), None, 300, t), vod(t + 300)); // the word appears: the run-out starts
        assert_eq!(run_out(Some("VOD"), Some(t + 300), 300, t + 300), vod(t + 300)); // still there at its end: it stops
        assert_eq!(run_out(None, Some(t + 300), 300, t + 60), None); // gone within the run-out: it records on
        assert_eq!(run_out(None, None, 300, t), None); // no word it pauses for (the option is off, or the title is clean)
    }

    #[test]
    fn pauses_until_offline_long_enough() {
        let t = 1_000;
        assert_eq!(pause_step(true, None, t), Some(None)); // still live
        assert_eq!(pause_step(true, Some(t), t + 60), Some(None)); // back online: restart the clock
        assert_eq!(pause_step(false, None, t), Some(Some(t))); // went offline
        assert_eq!(pause_step(false, Some(t), t + PAUSE_OFFLINE_SECS - 1), Some(Some(t)));
        assert_eq!(pause_step(false, Some(t), t + PAUSE_OFFLINE_SECS), None); // resume
    }

    fn schedule(login: &str, kind: &str, last: Option<&str>, skip: Option<&str>) -> db::Schedule {
        db::Schedule {
            login: login.into(),
            kind: kind.into(),
            quality: "best".into(),
            last: last.map(Into::into),
            skip: skip.map(Into::into),
            offline_since: None,
            display_name: login.into(),
            plan: None,
            raid_of: None,
        }
    }

    /// What a tick knows at `now` = 10 000, every channel in it with the default rules but those given.
    fn known(
        schedules: Vec<db::Schedule>,
        unfinished: Vec<Unfinished>,
        running: &[(&str, i64, &str)],
        rules: &[(&str, crate::channels::Rules)],
    ) -> Known {
        let running: Vec<(String, i64, String)> = running.iter().map(|(l, id, st)| (l.to_string(), *id, st.to_string())).collect();
        let logins = schedules.iter().map(|sch| &sch.login).chain(unfinished.iter().map(|u| &u.1)).chain(running.iter().map(|r| &r.0));
        let mut all_rules: HashMap<String, crate::channels::Rules> = logins.map(|l| (l.clone(), Default::default())).collect();
        all_rules.extend(rules.iter().map(|(l, r)| (l.to_string(), r.clone())));
        Known {
            now: 10_000,
            local: crate::local(now()),
            limit: None,
            schedules,
            unfinished,
            running,
            seen: HashMap::new(),
            limited: HashMap::new(),
            rules: all_rules,
            announced: HashMap::new(),
            all: Vec::new(),
        }
    }

    fn polled(live: &[StreamInfo]) -> Polled {
        let mut polled = Polled::default();
        for st in live {
            polled.live.entry(st.user_login.clone()).or_default().push(st.clone());
        }
        polled
    }

    fn live(login: &str, id: &str, game: &str, title: &str) -> StreamInfo {
        StreamInfo { id: id.into(), user_login: login.into(), game_name: game.into(), title: title.into(), ..Default::default() }
    }

    #[test]
    fn steps_through_each_schedule_by_its_rules() {
        use crate::channels::Rules;
        let id = |step: Step| match step {
            Step::Start(st) => format!("start {}", st.id),
            other => format!("{other:?}"),
        };
        let chess = Rules { games: vec!["Chess".into()], ..Default::default() };
        let p = polled(&[live("a", "s1", "Chess", "hi"), live("b", "s2", "Poker", "hi")]);
        let k = known(vec![schedule("a", "always", None, None), schedule("b", "always", None, None)], vec![], &[], &[("b", chess.clone())]);
        assert_eq!(id(step(&k.schedules[0], &k, &p)), "start s1");
        assert_eq!(id(step(&k.schedules[1], &k, &p)), "Nothing"); // not a category its rules record
        // "this stream" asked for it, whatever the rules say
        let k = known(vec![schedule("b", "current", Some("s2"), None)], vec![], &[], &[("b", chess.clone())]);
        assert_eq!(id(step(&k.schedules[0], &k, &p)), "start s2");
        // already captured; over, and nothing waits for it: done
        let k = known(vec![schedule("a", "current", Some("s1"), None)], vec![], &[("a", 7, "s1")], &[]);
        assert_eq!(id(step(&k.schedules[0], &k, &p)), "Nothing");
        let k = known(vec![schedule("a", "current", Some("s0"), None)], vec![], &[], &[]);
        assert_eq!(id(step(&k.schedules[0], &k, &polled(&[]))), "Done");
        // its recording waits for the stream to come back: not done yet
        let k = known(vec![schedule("a", "current", Some("s0"), None)], vec![(7, "a".into(), "s0".into(), Some(9_900))], &[], &[]);
        assert_eq!(id(step(&k.schedules[0], &k, &polled(&[]))), "Nothing");
        // paused: whether the channel counts as live
        let k = known(vec![schedule("a", "always", None, Some("s0"))], vec![], &[], &[]);
        assert_eq!(step(&k.schedules[0], &k, &p), Step::Paused(true));
        assert_eq!(step(&k.schedules[0], &k, &polled(&[])), Step::Paused(false));
        // a scheduled YouTube video "this stream" waits for
        let mut upcoming = polled(&[]);
        upcoming.upcoming.insert("v1".into());
        let k = known(vec![schedule("yt:UC1", "current", Some("v1"), None)], vec![], &[], &[]);
        assert_eq!(step(&k.schedules[0], &k, &upcoming), Step::Nothing);
    }

    #[test]
    fn skip_words_wait_for_the_title_of_a_stream_that_is_only_announced() {
        use crate::channels::Rules;
        let skip = Rules { exclude: vec!["rerun".into()], ..Default::default() };
        let k = |rules: &Rules| known(vec![schedule("a", "always", None, None)], vec![], &[], &[("a", rules.clone())]);
        let starts = |k: &Known, stream: StreamInfo| matches!(step(&k.schedules[0], k, &polled(&[stream])), Step::Start(_));
        // EventSub tells neither title nor language; Helix always has a language
        assert!(!starts(&k(&skip), live("a", "s1", "", "")));
        assert!(starts(&k(&skip), StreamInfo { language: "en".into(), ..live("a", "s1", "", "") }));
        assert!(starts(&k(&Rules::default()), live("a", "s1", "", "")));
        // another site's stream often has no title at all
        let site = known(vec![schedule("web:a", "always", None, None)], vec![], &[], &[("web:a", skip.clone())]);
        assert!(starts(&site, live("web:a", "s1", "", "")));
    }

    #[test]
    fn a_recording_waiting_to_go_on_holds_only_for_a_word_it_pauses_for() {
        use crate::channels::Rules;
        let p = polled(&[live("a", "s1", "Poker", "VOD break")]);
        let unfinished = vec![(7, "a".to_string(), "s1".to_string(), Some(9_000))];
        let skip = Rules { exclude: vec!["vod".into()], games: vec!["Chess".into()], ..Default::default() };
        // a skip word and another category don't keep a recording from going on
        let k = known(vec![schedule("a", "always", None, None)], unfinished.clone(), &[], &[("a", skip.clone())]);
        assert!(matches!(step(&k.schedules[0], &k, &p), Step::Start(st) if st.id == "s1"));
        let pause = Rules { pause: Some(true), ..skip };
        let k = known(vec![schedule("a", "always", None, None)], unfinished, &[], &[("a", pause)]);
        assert_eq!(step(&k.schedules[0], &k, &p), Step::HoldPaused(7, "vod"));
    }

    #[test]
    fn a_planned_schedule_starts_on_its_days_and_announced_ones() {
        let p = polled(&[live("a", "s1", "", "")]);
        let mut sch = schedule("a", "planned", None, None);
        sch.plan = Some(crate::plan::Plan { dates: vec![jiff::civil::date(2001, 1, 1)], ..Default::default() });
        let mut k = known(vec![sch], vec![], &[], &[]);
        assert_eq!(step(&k.schedules[0], &k, &p), Step::Nothing);
        k.schedules[0].plan.as_mut().unwrap().announced = true;
        k.announced.insert("a".into(), vec![k.local.date()]);
        assert!(matches!(step(&k.schedules[0], &k, &p), Step::Start(_)));
    }

    #[test]
    fn wants_each_stream_once_at_the_highest_rank_of_its_schedules() {
        use crate::channels::Rules;
        let high = Rules { priority: Some(1), ..Default::default() };
        let mut raid = schedule("r", "current", None, None);
        raid.raid_of = Some("a".into());
        let k = known(vec![schedule("a", "always", None, None), schedule("a", "current", None, None), raid], vec![], &[], &[("a", high)]);
        let (s1, s2) = (live("a", "s1", "", ""), live("r", "s2", "", ""));
        let wanting = wanting(&k, vec![(&k.schedules[0], &s1), (&k.schedules[1], &s1), (&k.schedules[2], &s2)]);
        let got: Vec<(usize, &str, i64)> = wanting.iter().map(|w| (w.schedules.len(), w.stream.id.as_str(), w.rank)).collect();
        assert_eq!(got, [(2, "s1", MANUAL_RANK), (1, "s2", 1)]); // a raid ranks as the channel that raided
    }

    #[test]
    fn notes_the_running_recordings_and_those_still_wanted_between_parts() {
        let unfinished = vec![(1, "a".into(), "s1".into(), None), (2, "b".into(), "s2".into(), None), (3, "c".into(), "s3".into(), None)];
        let k = known(vec![schedule("b", "always", None, None)], unfinished, &[("a", 1, "s1")], &[]);
        assert_eq!(noted(&k), [("a", 1, "s1"), ("b", 2, "s2")]); // c: no schedule wants it, it is saved
    }

    #[test]
    fn joins_the_recordings_whose_stream_is_over() {
        let unfinished = vec![
            (1, "a".into(), "s1".into(), Some(1_000)), // over long ago
            (2, "b".into(), "s2".into(), Some(9_990)), // just ended: it waits
            (3, "c".into(), "s3".into(), Some(1_000)), // its channel couldn't be checked
            (4, "d".into(), "s4".into(), Some(1_000)), // its channel started again
            (5, "e".into(), "s5".into(), Some(1_000)), // still live
        ];
        let schedules = ["a", "b", "c", "d", "e"].map(|l| schedule(l, "always", None, None)).into_iter().collect();
        let k = known(schedules, unfinished, &[], &[]);
        let mut p = polled(&[live("e", "s5", "", "")]);
        p.unknown.insert("c".into());
        let started = HashSet::from([("d".to_string(), "s9".to_string())]);
        assert_eq!(to_join(&k, &p, &HashSet::new(), &started, 10_000), [1]);
        assert!(to_join(&k, &p, &HashSet::from([1]), &started, 10_000).is_empty()); // its capture runs
    }

    #[test]
    fn goes_on_with_the_recording_open_recording_picks() {
        let unfinished = vec![(1, "a".into(), "s1".into(), Some(9_900)), (2, "yt:UC1".into(), "v1".into(), Some(9_900))];
        let k = known(vec![], unfinished, &[], &[]);
        assert_eq!(resumed(&k, "a", "s1").map(|u| u.0), Some(1));
        assert_eq!(resumed(&k, "a", "s2").map(|u| u.0), Some(1)); // a Twitch channel's new stream within the wait
        assert_eq!(resumed(&k, "yt:UC1", "v2").map(|u| u.0), None); // a YouTube recording is one video
        let k = Known { now: 9_900 + 301, ..k };
        assert_eq!(resumed(&k, "a", "s2").map(|u| u.0), None);
    }

    #[test]
    fn ranks_a_capture_by_the_schedules_that_want_it() {
        use crate::channels::Rules;
        let mut k = known(vec![], vec![], &[("a", 1, "s1"), ("b", 2, "s2")], &[("a", Rules { priority: Some(-1), ..Default::default() })]);
        k.all = vec![schedule("b", "current", Some("s2"), None)];
        assert_eq!((k.capture_rank("a", "s1"), k.capture_rank("b", "s2")), (-1, MANUAL_RANK));
    }

    #[tokio::test]
    async fn skips_fetching_before_and_while_it_runs() {
        let s = crate::test_state();
        let fetch = super::unless_skipped(&s, &s.skip_fetch, 1, std::future::pending::<()>());
        tokio::pin!(fetch);
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut fetch).await.is_err()); // still fetching
        s.skip_fetch.lock().unwrap().insert(1);
        s.skipped.notify_waiters();
        assert_eq!(fetch.await, None);
        assert_eq!(super::unless_skipped(&s, &s.skip_fetch, 1, async { 5 }).await, None); // skipped before it starts
        assert_eq!(super::unless_skipped(&s, &s.skip_fetch, 2, async { 5 }).await, Some(5));
        assert_eq!(super::unless_skipped(&s, &s.stop_join, 1, async { 5 }).await, Some(5));
    }

    #[test]
    fn a_capture_that_got_no_video_any_more_ended_with_its_last() {
        let ended = |wrote: Option<i64>| Watched { wrote: Mutex::new(wrote), ..Default::default() }.video_end(1000);
        assert_eq!(ended(Some(930)), 930); // stalled, cut off, or in an ad break
        assert_eq!(ended(Some(985)), 1000); // seen at the watchdog's last look
        assert_eq!(ended(None), 1000);
        // an ad break that ended before the watchdog looked again: its gap is written, and must not begin twice
        let ad = || Watched { ad_since: Mutex::new(Some(900)), wrote: Mutex::new(Some(900)) };
        let after = ad();
        assert_eq!(after.ad_ended(1000), Some(900));
        assert_eq!((after.video_end(1005), *after.ad_since.lock().unwrap()), (1005, None));
        assert_eq!(ad().video_end(1005), 900); // still on
    }

    #[tokio::test]
    async fn the_watchdog_goes_by_this_machines_clock() {
        let part = crate::test_dir("watched-part");
        let written_at = |at: i64| {
            let file = std::fs::File::create(part.join("seg00000.ts")).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(at as u64)).unwrap();
        };
        let watched = Watched::default();
        // a share whose clock runs ten minutes behind: what it writes is new all the same
        let began = now();
        written_at(began - 600);
        tokio::select! {
            _ = watchdog(&part, &watched) => unreachable!("neither stalled nor out of room"),
            () = until(|| watched.wrote.lock().unwrap().is_some_and(|wrote| wrote >= began)) => {}
        }
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn a_frame_goes_by_the_name_it_is_given() {
        let dir = crate::test_dir("frame-name");
        crate::test_video(2, &dir, &["100%d.mp4"]);
        thumbnail(&dir.join("100%d.mp4"), &dir.join("100%d.jpg"), 0, 160).await.unwrap();
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        files.sort();
        assert_eq!(files, ["100%d.jpg", "100%d.mp4"]);
    }

    #[test]
    fn describes_start_delay() {
        assert_eq!(delay(-3), "0 s"); // Twitch's clock ahead of ours
        assert_eq!(delay(47), "47 s");
        assert_eq!(delay(150), "2 min");
        assert_eq!(delay(7500), "2 h 5 min");
    }

    #[test]
    fn selects_resolution_at_best_framerate() {
        assert_eq!(stream_selector("1080p"), "1080p60,1080p30,1080p,best");
        assert_eq!(stream_selector("best"), "best");
        assert_eq!(stream_selector("worst"), "worst");
        assert_eq!(stream_selector("audio_only"), "audio_only,best");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_dies_with_the_thread_that_spawned_it() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::thread::spawn(|| {
            let mut sleep = std::process::Command::new("sleep");
            sleep.arg("60");
            die_with_parent(&mut sleep, libc::SIGTERM);
            sleep.spawn().unwrap()
        })
        .join()
        .unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    }
}

/// The real pipeline: streamlink and ffmpeg against local files and a local HLS stream. Needs both:
/// `cargo test -- --ignored captures_and_joins_parts` (or all of them with `--ignored`).
#[cfg(test)]
pub(crate) mod pipeline_test {
    use super::{announce_on_video, open_recording, run, spawn_capture};
    use crate::finalize::{claim_finalize, finish_part};
    use crate::twitch::StreamInfo;
    use crate::{ffprobe, one};
    use std::path::Path;

    fn layout(root: &Path) -> crate::naming::Layout {
        crate::naming::Layout {
            root: root.to_path_buf(),
            folder: crate::naming::DEFAULT_FOLDER.into(),
            file: crate::naming::DEFAULT_FILE.into(),
        }
    }

    /// Where the first sound track's packets are further apart than one and a half AAC frames: `(time, length)`.
    pub(crate) fn audio_gaps(path: &Path) -> Vec<(f64, f64)> {
        let probe = |entries: &str| -> Vec<f64> {
            ffprobe(path, &[entries, "-select_streams", "a:0"]).lines().filter_map(|l| l.parse().ok()).collect()
        };
        let frame = 1024.0 / probe("stream=sample_rate")[0];
        probe("packet=pts_time").windows(2).filter(|w| w[1] - w[0] > 1.5 * frame).map(|w| (w[0], w[1] - w[0])).collect()
    }

    #[test]
    fn opens_recordings_where_the_templates_say() {
        let s = crate::test_state();
        let root = crate::test_path("templates");
        let layout = crate::naming::Layout { root: root.clone(), folder: "{service}/{login}".into(), file: "{title}".into() };
        let first = open_recording(&s.db.lock().unwrap(), "chan", "Chan", "best", &stream(), &layout, &Default::default()).unwrap();
        assert_eq!(first.dir, root.join("Twitch").join("chan").join("Test"));
        std::fs::create_dir_all(&first.dir).unwrap();
        // the next stream with the same title gets a number instead of the same folder
        let next = StreamInfo { id: "s2".into(), ..stream() };
        let second = open_recording(&s.db.lock().unwrap(), "chan", "Chan", "best", &next, &layout, &Default::default()).unwrap();
        assert_eq!(second.dir, root.join("Twitch").join("chan").join("Test (2)"));
    }

    #[test]
    fn goes_on_with_a_new_stream_within_the_wait() {
        let s = crate::test_state();
        let root = crate::test_path("comeback");
        let db = s.db.lock().unwrap();
        let open = |id: &str| {
            open_recording(&db, "chan", "Chan", "best", &StreamInfo { id: id.into(), ..stream() }, &layout(&root), &Default::default())
                .unwrap()
        };
        let first = open("s1");
        // the stream ended a minute ago and comes back as a new one: same recording, an offline gap between
        db.execute("UPDATE recording_parts SET ended_at = ?1", [crate::now() - 60]).unwrap();
        let second = open("s2");
        assert_eq!((second.history_id, second.restart), (first.history_id, true));
        let (stream_id, cause): (String, String) =
            db.query_row("SELECT stream_id, (SELECT cause FROM gaps) FROM history", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((stream_id.as_str(), cause.as_str()), ("s2", "offline"));
        // past the 5 minutes it is a recording of its own
        db.execute("UPDATE recording_parts SET ended_at = ?1", [crate::now() - 301]).unwrap();
        db.execute("DELETE FROM gaps", []).unwrap();
        assert_ne!(open("s3").history_id, first.history_id);
        drop(db);
    }

    /// Opens the next part of `stream()`'s recording below `root`.
    fn open(s: &crate::St, root: &Path) -> super::Opened {
        open_recording(&s.db.lock().unwrap(), "chan", "Chan", "best", &stream(), &layout(root), &Default::default()).unwrap()
    }

    /// A recording of `stream()` whose first part has video and ended a minute ago.
    async fn recorded_a_part(s: &crate::St, root: &Path) {
        let first = open(s, root);
        std::fs::create_dir_all(&first.part_dir).unwrap();
        std::fs::write(first.part_dir.join("seg00000.ts"), "x").unwrap();
        finish_part(s, "chan", first.history_id, &first.part_dir, crate::now(), false, None).await;
        crate::seed(s, &format!("UPDATE recording_parts SET ended_at = {}", crate::now() - 60));
    }

    #[tokio::test]
    async fn the_gap_after_a_stall_begins_where_its_video_ended() {
        let s = crate::test_state();
        let root = crate::test_path("stalled-part");
        let first = open(&s, &root);
        std::fs::create_dir_all(&first.part_dir).unwrap();
        std::fs::write(first.part_dir.join("seg00000.ts"), "x").unwrap();
        // its last video came 70 s before the watchdog ended it
        let video_end = crate::now() - 70;
        finish_part(&s, "chan", first.history_id, &first.part_dir, video_end, false, None).await;
        let next = open(&s, &root);
        assert_eq!((one::<i64>(&s, "SELECT from_at FROM gaps"), one::<i64>(&s, "SELECT to_at FROM gaps")), (video_end, next.opened_at));
    }

    #[tokio::test]
    async fn a_capture_counts_as_running_until_its_part_is_closed() {
        let s = crate::test_state();
        let root = crate::test_path("closing-part");
        let first = open(&s, &root);
        let id = first.history_id;
        // its capture has ended, and with it the receiver of its stop
        drop(super::tests::capturing_as(&s, "chan", id, "s1", 100));
        finish_part(&s, "chan", id, &first.part_dir, crate::now(), false, None).await;
        assert!(s.recordings.lock().unwrap().is_empty());
        // stopped, and recorded again under the same id before its part was closed: the new capture goes on
        let _kill = super::tests::capturing_as(&s, "chan", id, "s1", 100);
        finish_part(&s, "chan", id, &first.part_dir, crate::now(), false, None).await;
        assert!(s.recordings.lock().unwrap().contains_key(&id));
    }

    #[tokio::test]
    async fn drops_a_restart_that_got_no_video_and_keeps_its_gap() {
        let s = crate::test_state();
        let root = crate::test_path("empty-restart");
        recorded_a_part(&s, &root).await;
        // the stream ended, but its platform still calls it live: the restart gets no video
        let restart = open(&s, &root);
        let note = Some("error: No playable streams found on this URL".to_string());
        finish_part(&s, "chan", restart.history_id, &restart.part_dir, crate::now(), false, note).await;
        announce_on_video(s.clone(), "chan".into(), restart.history_id, restart.part_dir, restart.opened_at, "restarted".into()).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 0);
        assert_eq!(one::<Option<String>>(&s, "SELECT error FROM history"), None);
        assert_eq!(one::<i64>(&s, "SELECT to_at FROM gaps"), restart.opened_at);
        // once the stream is over, that gap is still part of the recording
        assert!(claim_finalize(&s, restart.history_id));
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM history"), restart.opened_at);
    }

    #[tokio::test]
    async fn a_first_part_that_got_no_video_is_missing_from_it() {
        let s = crate::test_state();
        let root = crate::test_path("empty-first");
        let first = open(&s, &root);
        std::fs::create_dir_all(&first.part_dir).unwrap();
        crate::seed(&s, "UPDATE recording_parts SET started_at = started_at - 90; UPDATE history SET started_at = started_at - 90");
        finish_part(&s, "chan", first.history_id, &first.part_dir, crate::now() - 30, false, None).await;
        // the video begins with the next part: all the time before it is one gap
        let next = open(&s, &root);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM gaps"), 1);
        assert_eq!(one::<i64>(&s, "SELECT from_at - (SELECT started_at FROM history) FROM gaps"), 0);
        assert_eq!(one::<i64>(&s, "SELECT to_at FROM gaps"), next.opened_at);
    }

    #[tokio::test]
    async fn goes_on_from_the_gap_of_a_dropped_restart() {
        let s = crate::test_state();
        let root = crate::test_path("restart-after-empty");
        recorded_a_part(&s, &root).await;
        let empty = open(&s, &root);
        finish_part(&s, "chan", empty.history_id, &empty.part_dir, crate::now(), false, None).await;
        crate::seed(&s, "UPDATE gaps SET to_at = to_at - 30");
        // the stream did go on: one gap until the next part, which gets video
        let next = open(&s, &root);
        assert_eq!(next.part_dir, empty.part_dir);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM gaps"), 1);
        assert_eq!(one::<i64>(&s, "SELECT to_at FROM gaps"), next.opened_at);
        std::fs::create_dir_all(&next.part_dir).unwrap();
        std::fs::write(next.part_dir.join("seg00000.ts"), "x").unwrap();
        let text = "Chan: recording restarted after an interruption";
        announce_on_video(s.clone(), "chan".into(), next.history_id, next.part_dir, next.opened_at, text.into()).await;
        assert_eq!(super::tests::texts(&s, "recording_started"), [text]);
    }

    #[tokio::test]
    async fn a_gap_while_the_stream_was_held_keeps_why_and_tells_of_no_restart() {
        let s = crate::test_state();
        let root = crate::test_path("held-restart");
        recorded_a_part(&s, &root).await;
        // its capture ended as the stream became private
        crate::seed(&s, "UPDATE recording_parts SET held = 'private'");
        // a restart that got no video in between doesn't split the gap
        let empty = open(&s, &root);
        finish_part(&s, "chan", empty.history_id, &empty.part_dir, crate::now(), false, None).await;
        let next = open(&s, &root);
        assert!(next.restart && next.held);
        assert_eq!(one::<String>(&s, "SELECT group_concat(cause || ':' || held) FROM gaps"), "held:private");
        assert_eq!(one::<i64>(&s, "SELECT to_at FROM gaps"), next.opened_at);
        assert_eq!(super::started_text("Chan", &next, None, None), None);
        // a capture that broke afterwards is an interruption again, and its restart says so
        std::fs::create_dir_all(&next.part_dir).unwrap();
        std::fs::write(next.part_dir.join("seg00000.ts"), "x").unwrap();
        finish_part(&s, "chan", next.history_id, &next.part_dir, crate::now(), false, None).await;
        let again = open(&s, &root);
        assert!(!again.held);
        assert_eq!(one::<String>(&s, "SELECT group_concat(cause || ':' || COALESCE(held, '-')) FROM gaps"), "held:private,interrupted:-");
        let text = super::started_text("Chan", &again, None, None);
        assert_eq!(text.as_deref(), Some("Chan: recording restarted after an interruption"));
    }

    #[tokio::test]
    async fn a_recording_the_limit_held_back_says_it_goes_on() {
        let s = crate::test_state();
        let root = crate::test_path("limited-restart");
        recorded_a_part(&s, &root).await;
        crate::seed(&s, &format!("UPDATE history SET limited_at = {}", crate::now() - 30));
        let next = open(&s, &root);
        let text = super::started_text("Chan", &next, None, None);
        assert_eq!(text.as_deref(), Some("Chan: recording goes on, a slot is free"));
    }

    #[tokio::test]
    async fn a_pause_ends_once_the_next_part_has_video() {
        let s = crate::test_state();
        let root = crate::test_path("paused-restart");
        recorded_a_part(&s, &root).await;
        crate::seed(&s, "UPDATE history SET paused_for = 'VOD'");
        // a restart that gets no video doesn't end it
        let empty = open(&s, &root);
        finish_part(&s, "chan", empty.history_id, &empty.part_dir, crate::now(), false, None).await;
        announce_on_video(s.clone(), "chan".into(), empty.history_id, empty.part_dir, empty.opened_at, "resumed".into()).await;
        assert_eq!(one::<String>(&s, "SELECT paused_for FROM history"), "VOD");
        let next = open(&s, &root);
        assert_eq!(next.paused.as_deref(), Some("VOD"));
        std::fs::create_dir_all(&next.part_dir).unwrap();
        std::fs::write(next.part_dir.join("seg00000.ts"), "x").unwrap();
        announce_on_video(s.clone(), "chan".into(), next.history_id, next.part_dir, next.opened_at, "resumed".into()).await;
        assert_eq!(one::<Option<String>>(&s, "SELECT paused_for FROM history"), None);
    }

    #[tokio::test]
    async fn a_part_that_downloaded_faster_than_real_time_ends_its_one_time_schedules() {
        let site = "web:example.tv-news";
        let removed = "Example News is a finished video, not a live stream: saved once, schedule removed";
        let over = "Example News looks like a finished video: saved, and nothing more is recorded until its site goes offline";
        // (segments of 6 s, seconds it took, ended on its own, parts judged, finished): 300 s of video in 20 s a download,
        // in 290 s a live stream, stopped after 20 s not judged; a 30 s clip in 5 s only once a second part was that fast
        let cases =
            [(50, 20, true, 1, true), (50, 290, true, 1, false), (50, 20, false, 1, false), (5, 5, true, 1, false), (5, 5, true, 2, true)];
        // the schedules, how many of them a finished video leaves, and what Activity says then
        let schedules: [(&[&str], i64, Option<&str>); 5] = [
            (&["current", "next"], 0, Some(removed)),
            (&["always"], 1, Some(over)),
            (&["planned"], 1, Some(over)),
            (&["current", "always", "planned"], 2, Some(over)),
            (&[], 0, None),
        ];
        for ((segments, wall, ended, parts, finished), (kinds, left, text)) in
            cases.into_iter().flat_map(|case| schedules.into_iter().map(move |schedules| (case, schedules)))
        {
            let s = crate::test_state();
            let root = crate::test_path(&format!("finished-video-{segments}-{wall}-{ended}-{parts}-{}", kinds.join("-")));
            for kind in kinds {
                crate::seed(&s, &format!("INSERT INTO schedules(login, kind, quality) VALUES ('{site}', '{kind}', 'best')"));
            }
            let live = StreamInfo { user_login: site.into(), user_name: "Example News".into(), ..stream() };
            let opened =
                open_recording(&s.db.lock().unwrap(), site, "Example News", "best", &live, &layout(&root), &Default::default()).unwrap();
            std::fs::create_dir_all(&opened.part_dir).unwrap();
            let playlist: String = (0..segments).map(|n| format!("#EXTINF:6.000000,\nseg{n:05}.ts\n")).collect();
            std::fs::write(opened.part_dir.join("index.m3u8"), format!("#EXTM3U\n{playlist}#EXT-X-ENDLIST\n")).unwrap();
            std::fs::write(opened.part_dir.join("seg00000.ts"), "x").unwrap();
            crate::seed(
                &s,
                &format!(
                    "INSERT INTO sites(login, url, tool, judge, name, live_id) VALUES ('{site}', 'https://example.tv/news', 'streamlink', 'streamlink', '', 's1');
                     UPDATE recording_parts SET started_at = {}",
                    crate::now() - wall
                ),
            );
            for _ in 0..parts {
                crate::sites::end_if_finished(&s, site, opened.history_id, &opened.part_dir, ended).unwrap();
            }
            let case = format!("{segments} {wall} {ended} {parts} {kinds:?}");
            let expected = if finished { left } else { kinds.len() as i64 };
            assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), expected, "{case}");
            assert_eq!(super::tests::texts(&s, "finished_video"), Vec::from_iter(text.filter(|_| finished)), "{case}");
            // where a schedule stays, the stream is over: no more parts until the site is offline
            assert_eq!(one::<bool>(&s, "SELECT live_over FROM sites"), finished && left > 0, "{case}");
            // saved by the poll, as no schedule wants it or its stream isn't live to it any more
            assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        }
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn a_site_that_cant_be_captured_keeps_its_token_out_of_the_error() {
        let part = crate::test_path("site-token");
        let base = crate::test_serve(axum::Router::new()).await;
        let address = format!("{base}/live?token=S3cret");
        let s = crate::test_state();
        crate::seed(
            &s,
            &format!(
                "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:token', '{address}', 'streamlink', 'streamlink', 'Token');
                 INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'web:token', '1000', 0, 'recording')"
            ),
        );
        let kill_rx = super::tests::capturing_as(&s, "web:token", 1, "1000", crate::now());
        let (streamlink, ffmpeg) = spawn_capture(&s, &address, "best", &[], &part, None, None).unwrap();
        run(s.clone(), "web:token".into(), 1, part.clone(), streamlink, ffmpeg, kill_rx, false).await;
        let error = one::<String>(&s, "SELECT error FROM history");
        assert!(error.contains("/live") && !error.contains("S3cret"), "{error}");
        let logged = crate::logs::since(0).0.into_iter().filter(|l| l.text.starts_with("[web:token]")).map(|l| l.text).collect::<Vec<_>>();
        assert!(!logged.is_empty() && !logged.iter().any(|text| text.contains("S3cret")), "{logged:?}");
    }

    #[tokio::test]
    #[ignore = "runs yt-dlp and ffmpeg"]
    async fn captures_a_site_with_yt_dlp() {
        let tmp = crate::test_path("ytdlp-capture");
        let (source, part) = (tmp.join("source"), tmp.join("part"));
        // a stream still going on: no end in its playlist, so yt-dlp follows it and hands it to ffmpeg
        crate::test_video(12, &source, &["-f", "hls", "-hls_time", "2", "-hls_list_size", "0", "-hls_flags", "omit_endlist", "index.m3u8"]);
        let base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&source))).await;
        let s = crate::test_state();
        let (ytdlp, ffmpeg) = super::spawn_ytdlp(&format!("{base}/index.m3u8"), "best", &part).unwrap();
        let (kill, kill_rx) = tokio::sync::oneshot::channel();
        let running = tokio::spawn(run(s.clone(), "web:local".into(), 1, part.clone(), ytdlp, ffmpeg, kill_rx, true));
        crate::until(|| crate::capture::has_video(&part)).await;
        // stopped: yt-dlp and what it started end, so the segmenter sees the end at once instead of after its 30 s
        let stopped = std::time::Instant::now();
        kill.send(()).unwrap();
        running.await.unwrap();
        assert!(stopped.elapsed() < std::time::Duration::from_secs(10), "{:?}", stopped.elapsed());
        let got: f64 = crate::finalize::read_segments(vec![(part, 0, true)]).await.unwrap().iter().map(|seg| seg.duration).sum();
        assert!(got > 0.0, "{got} s");
        // A finished video: yt-dlp downloads it and ends on its own. Three such parts with the same start are one whatever
        // each took, yt-dlp's startup included (fewer when they are fast): this stream's schedule goes, the other stays and
        // the stream is over for it, while the capture still counts as running.
        let vod = tmp.join("vod");
        crate::test_video(30, &vod, &["-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "index.m3u8"]);
        let vod_base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&vod))).await;
        crate::seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('web:local', 'current', 'best'), ('web:local', 'always', 'best');
             INSERT INTO sites(login, url, tool, judge, name, live_id) VALUES ('web:local', 'http://local/', 'yt-dlp', 'yt-dlp', 'Local', '1000');
             INSERT INTO history(id, login, stream_id, started_at, status, display_name) VALUES (2, 'web:local', '1000', 0, 'recording', 'Local')",
        );
        for n in 1..=3 {
            let part = tmp.join(format!("vod{n}"));
            let opened = format!("INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (2, {n}, ?1, ?2)");
            crate::exec(&s, &opened, rusqlite::params![part.to_string_lossy(), crate::now()]);
            let kill_rx = super::tests::capturing_as(&s, "web:local", 2, "1000", crate::now());
            let (ytdlp, ffmpeg) = super::spawn_ytdlp(&format!("{vod_base}/index.m3u8"), "best", &part).unwrap();
            run(s.clone(), "web:local".into(), 2, part, ytdlp, ffmpeg, kill_rx, true).await;
        }
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind) FROM schedules"), "always");
        assert!(one::<bool>(&s, "SELECT live_over FROM sites"));
        assert_eq!(
            super::tests::texts(&s, "finished_video"),
            ["Local looks like a finished video: saved, and nothing more is recorded until its site goes offline"]
        );
    }

    fn stream() -> StreamInfo {
        StreamInfo {
            id: "s1".into(),
            user_id: "1".into(),
            user_login: "chan".into(),
            user_name: "Chan".into(),
            title: "Test".into(),
            game_name: "Testing".into(),
            viewer_count: 1,
            started_at: "2026-01-01T00:00:00Z".into(),
            language: "en".into(),
        }
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn captures_and_joins_parts() {
        let tmp = crate::test_path("pipeline");
        let (source, download) = (tmp.join("source"), tmp.join("recordings"));
        crate::test_video(12, &source, &["-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "index.m3u8"]);
        let base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&source))).await;
        let url = format!("hls://{base}/index.m3u8");

        let s = crate::test_state();
        // the first capture, then a restart of the same stream after a pause; streamlink's debug log
        // names the segments each part holds
        let debug = ["--loglevel".to_string(), "debug".to_string()];
        let mut history_id = 0;
        for _ in 0..2 {
            let opened = open(&s, &download);
            history_id = opened.history_id;
            let (streamlink, ffmpeg) = spawn_capture(&s, &url, "best", &debug, &opened.part_dir, None, None).unwrap();
            let (_kill, kill_rx) = tokio::sync::oneshot::channel();
            run(s.clone(), "chan".into(), history_id, opened.part_dir, streamlink, ffmpeg, kill_rx, false).await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM gaps"), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE first_seq = 0 AND last_seq IS NULL"), 2);
        let dirs = crate::all::<String>(&s, "SELECT dir FROM recording_parts");
        assert_eq!(dirs.iter().map(|dir| crate::capture::last_segment(dir.as_ref())).collect::<Vec<_>>(), [Some(5); 2]);

        // a third part, stopped by the user right away: the recording is joined without waiting for the poller
        let opened = open(&s, &download);
        let (streamlink, ffmpeg) = spawn_capture(&s, &url, "best", &[], &opened.part_dir, None, None).unwrap();
        // stopped before it starts: a stop after a delay raced the 12 s test stream, which a fast runner reads to its end first
        let (kill, kill_rx) = tokio::sync::oneshot::channel();
        kill.send(()).unwrap();
        run(s.clone(), "chan".into(), history_id, opened.part_dir, streamlink, ffmpeg, kill_rx, false).await;
        assert!(!claim_finalize(&s, history_id), "already joined after the stop");
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
        let mp4 = std::path::PathBuf::from(one::<String>(&s, "SELECT file FROM history"));
        let length: f64 = ffprobe(&mp4, &["format=duration"]).parse().unwrap();
        assert!((22.0..38.0).contains(&length), "two 12 s captures and a stopped one, got {length} s");
        // the sound runs on across the segments of a part; only between parts may it pause
        let parts = one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts") as usize;
        let gaps = audio_gaps(&mp4);
        assert!(gaps.len() < parts, "gaps in the sound of {parts} parts at (time, length) {gaps:?}");
        assert!(!mp4.with_extension("").exists(), "the part folder is gone");
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn a_killed_server_knows_the_last_segment_of_an_open_part() {
        let tmp = crate::test_path("killed-pipeline");
        let source = tmp.join("source");
        // six segments of a stream that is still going on; by the length its playlist names, streamlink waits minutes for more
        crate::test_video(12, &source, &["-f", "hls", "-hls_time", "2", "-hls_list_size", "0", "-hls_flags", "omit_endlist", "index.m3u8"]);
        let playlist = std::fs::read_to_string(source.join("index.m3u8")).unwrap();
        std::fs::write(source.join("index.m3u8"), playlist.replace("TARGETDURATION:2", "TARGETDURATION:300")).unwrap();
        let base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&source))).await;
        let s = crate::test_state();
        let opened = open(&s, &tmp);
        let (id, part) = (opened.history_id, opened.part_dir);
        let args = ["--loglevel", "debug", "--hls-live-restart"].map(String::from);
        let (streamlink, ffmpeg) = spawn_capture(&s, &format!("hls://{base}/index.m3u8"), "best", &args, &part, None, None).unwrap();
        let (_kill, kill_rx) = tokio::sync::oneshot::channel();
        let running = tokio::spawn(run(s.clone(), "chan".into(), id, part.clone(), streamlink, ffmpeg, kill_rx, false));
        crate::until(|| crate::capture::last_segment(&part) == Some(5) && crate::capture::has_video(&part)).await;
        running.abort();
        let _ = running.await;
        crate::finalize::leftovers(&s);
        // the stream goes on in the next part; no video id: the fetch this sets off gives up at once instead of asking YouTube
        crate::seed(
            &s,
            "UPDATE history SET stream_id = NULL;
             INSERT INTO gaps(history_id, from_at, to_at, cause) SELECT history_id, ended_at, ended_at + 60, 'interrupted' FROM recording_parts;
             INSERT INTO recording_parts(history_id, idx, dir, started_at) SELECT history_id, 2, 'p2', ended_at + 60 FROM recording_parts",
        );
        super::first_segment(&s, id, std::path::Path::new("p2"), 20);
        assert_eq!(one::<String>(&s, "SELECT from_seq || '-' || to_seq FROM gaps"), "6-20");
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn a_limited_capture_records_and_stops_cleanly() {
        let tmp = crate::test_path("limited-pipeline");
        let source = tmp.join("source");
        crate::test_video(60, &source, &["-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "index.m3u8"]);
        let bytes: u64 = std::fs::read_dir(&source).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).sum();
        let base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&source))).await;
        let url = format!("hls://{base}/index.m3u8");
        let s = crate::test_state();
        let seconds = |part: std::path::PathBuf| async move {
            crate::finalize::read_segments(vec![(part, 0, true)]).await.unwrap().iter().map(|seg| seg.duration).sum::<f64>()
        };

        // at a third of the stream a second: all of it, in about three seconds
        let part = tmp.join("p1");
        let started = std::time::Instant::now();
        let (mut streamlink, mut ffmpeg) = spawn_capture(&s, &url, "best", &[], &part, Some(bytes / 3), None).unwrap();
        let both = async { streamlink.wait().await.unwrap().success() && ffmpeg.wait().await.unwrap().success() };
        assert!(tokio::time::timeout(std::time::Duration::from_secs(60), both).await.expect("both end with the stream"));
        assert!(started.elapsed() >= std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        let got = seconds(part).await;
        assert!((59.0..=61.0).contains(&got), "the whole stream: {got} s");

        // far slower, stopped partway as `run` stops a capture: ffmpeg sees the end and closes what it has
        let part = tmp.join("p2");
        let (mut streamlink, mut ffmpeg) = spawn_capture(&s, &url, "best", &[], &part, Some(bytes / 12), None).unwrap();
        // not after a set time: on a busy machine streamlink may only be starting, and without any video ffmpeg fails
        crate::until(|| crate::capture::has_video(&part)).await;
        streamlink.kill().await.unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(60), ffmpeg.wait()).await;
        assert!(ended.is_ok_and(|status| status.is_ok_and(|st| st.success())), "ffmpeg ended cleanly");
        let got = seconds(part).await;
        assert!(got > 0.0 && got < 59.0, "part of the stream: {got} s");
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn records_an_extensions_channel_through_a_break_into_one_file() {
        use crate::{St, capture, recorder::tick, seed};
        use serde_json::json;
        let (s, root) = crate::test_library("extension-lifecycle");
        // a stream that goes on for as long as the test looks at it
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let mut stream = tokio::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "sine",
            ])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "30", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .args(["-f", "hls", "-hls_time", "1", "-hls_list_size", "6", "-hls_flags", "delete_segments", "live.m3u8"])
            .current_dir(&source)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        crate::until(|| source.join("live.m3u8").exists()).await;
        let videos = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&source))).await;
        let live = json!({ "live": true, "id": "42", "title": "Morning show", "video": format!("{videos}/live.m3u8") });
        let (server, files) = crate::services::extension::tests::channels(json!({ "anna": live })).await;
        crate::services::extension::tests::demo(&s, &server);
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('demo:anna', 'always', 'best')");
        let parts = |s: &St| one::<i64>(s, "SELECT COUNT(*) FROM recording_parts");
        let video = |s: &St, part: i64| {
            let dir: String = one(s, &format!("SELECT dir FROM recording_parts WHERE idx = {part}"));
            capture::has_video(std::path::Path::new(&dir))
        };
        // polls as the poll loop does, more often, until `done`
        let poll_until = async |done: &dyn Fn() -> bool| {
            for _ in 0..60 {
                tick(&s, None).await.unwrap();
                if done() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            panic!("not within a minute");
        };
        poll_until(&|| parts(&s) == 1 && video(&s, 1)).await;
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;

        // a break ends the part, not the recording
        files.lock().unwrap()["anna"]["live"] = json!("break");
        let ended = || one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NOT NULL") == 1;
        tokio::time::sleep(std::time::Duration::from_secs(5)).await; // answers are asked for again once they are that old
        poll_until(&ended).await;
        assert_eq!(one::<String>(&s, "SELECT held FROM recording_parts"), "break");
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        assert_eq!(one::<Option<String>>(&s, "SELECT error FROM history"), None);

        files.lock().unwrap()["anna"]["live"] = json!(true);
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        poll_until(&|| parts(&s) == 2 && video(&s, 2)).await;
        assert_eq!(one::<String>(&s, "SELECT cause || ' ' || held FROM gaps"), "held break");
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let kill = s.recordings.lock().unwrap().values_mut().next().unwrap().kill.take();
        kill.unwrap().send(()).unwrap();
        crate::until(|| one::<String>(&s, "SELECT status FROM history") == "done").await;
        stream.kill().await.unwrap();

        let file = std::path::PathBuf::from(one::<String>(&s, "SELECT file FROM history"));
        assert!(file.parent().unwrap().ends_with("Demo/anna"), "{}", file.display());
        // both streams are whole and begin together
        let lengths: Vec<f64> = ffprobe(&file, &["stream=duration"]).lines().map(|secs| secs.parse().unwrap()).collect();
        assert!(lengths.len() == 2 && lengths.iter().all(|secs| *secs > 6.0) && (lengths[0] - lengths[1]).abs() < 0.3, "{lengths:?}");
        let starts: Vec<f64> = ffprobe(&file, &["stream=start_time"]).lines().map(|secs| secs.parse().unwrap()).collect();
        assert!((starts[0] - starts[1]).abs() < 0.1, "{starts:?}");
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn keeps_streamlinks_error_when_a_capture_fails() {
        let s = crate::test_state();
        let opened = open(&s, &crate::test_path("failing"));
        let (streamlink, ffmpeg) = spawn_capture(&s, "nothing://x", "best", &[], &opened.part_dir, None, None).unwrap();
        let (_kill, kill_rx) = tokio::sync::oneshot::channel();
        run(s.clone(), "chan".into(), opened.history_id, opened.part_dir, streamlink, ffmpeg, kill_rx, false).await;
        let error: String = one(&s, "SELECT error FROM history");
        assert!(error.starts_with("error: No plugin can handle URL: nothing://x"), "{error}");
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording", "the poller decides whether it goes on");
        assert!(one::<Option<i64>>(&s, "SELECT ended_at FROM recording_parts").is_some());
        assert!(s.recordings.lock().unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn a_limited_download_takes_its_time() {
        let dir = crate::test_path("throttled");
        crate::test_video(4, &dir, &["-f", "mpegts", "source.ts"]);
        // 2 MB: the video, then transport stream null packets (PID 0x1FFF) that ffmpeg passes over
        let mut input = std::fs::read(dir.join("source.ts")).unwrap();
        let null: Vec<u8> = [0x47, 0x1F, 0xFF, 0x10].into_iter().chain([0xFF; 184]).collect();
        while input.len() + 188 <= 2_000_000 {
            input.extend(&null);
        }
        let part = dir.join("v1");
        std::fs::create_dir_all(&part).unwrap();
        let mut ffmpeg = super::spawn_segmenter(&part, std::process::Stdio::piped(), None).unwrap();
        let started = std::time::Instant::now();
        super::throttle(&input[..], ffmpeg.stdin.take().unwrap(), 1_000_000).await;
        assert!(ffmpeg.wait().await.unwrap().success(), "ffmpeg saw the input end");
        assert!(started.elapsed() >= std::time::Duration::from_millis(1500), "{:?}", started.elapsed());
        let got: f64 = crate::finalize::read_segments(vec![(part, 0, true)]).await.unwrap().iter().map(|seg| seg.duration).sum();
        assert!((3.5..=4.5).contains(&got), "the whole video arrived: {got} s");
    }
}
