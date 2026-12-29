//! A recording is a folder with one subfolder per part (`p1`, `p2` …: each start of streamlink for the
//! same stream, plus `v…` parts filled in from the VOD). Each part is a run of short MPEG-TS segments
//! with an HLS playlist, so the recording can be watched while it runs and a crash loses at most one
//! segment. Finalizing joins all segments, in wall-clock order, into one MP4.

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

/// One segment file with its length and when (wall clock) it was recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub path: PathBuf,
    pub duration: f64,
    pub wall_start: f64,
}

/// `(duration, file name)` per entry of an ffmpeg segment playlist.
pub fn parse_playlist(text: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    let mut duration = None;
    for line in text.lines().map(str::trim) {
        if let Some(d) = line.strip_prefix("#EXTINF:") {
            duration = d.split(',').next().and_then(|d| d.parse().ok());
        } else if !line.is_empty() && !line.starts_with('#') {
            out.push((duration.take().unwrap_or(0.0), line.to_string()));
        }
    }
    out
}

/// The segments a part's playlist lists so far; none while it has no playlist.
pub fn listed(part: &Path) -> Vec<(f64, String)> {
    std::fs::read_to_string(part.join("index.m3u8")).map(|text| parse_playlist(&text)).unwrap_or_default()
}

/// How much video those are, in seconds.
pub fn listed_secs(part: &Path) -> f64 {
    listed(part).iter().map(|(secs, _)| secs).sum()
}

/// Where wall-clock time `wall` lands in the joined video, given its segments in order. A moment that
/// wasn't recorded (a gap) maps to where the video continues.
pub fn media_time(segments: &[Segment], wall: f64) -> f64 {
    let mut media = 0.0;
    for seg in segments {
        if wall < seg.wall_start {
            return media;
        }
        if wall < seg.wall_start + seg.duration {
            return media + wall - seg.wall_start;
        }
        media += seg.duration;
    }
    media
}

/// How much a line of streamlink's output matters, by the level streamlink gave it.
pub fn streamlink_level(line: &str) -> crate::logs::Level {
    use crate::logs::Level;
    if line.contains("][debug]") || line.contains("][trace]") {
        Level::Debug
    } else if line.contains("][warning]") || line.contains("][error]") || line.starts_with("error:") {
        Level::Warn
    } else {
        Level::Info
    }
}

/// A gap as `(from, to, filled)`, in seconds from the start of the recording.
pub type Gap = (i64, i64, bool);

/// Where a moment `offset` seconds into the recording (wall clock) lands in its video: the gaps before
/// it that weren't filled in are not in the video.
pub fn video_offset(offset: i64, gaps: &[Gap]) -> i64 {
    // a missed start (`head`) lies before the recording began, at negative offsets: nothing of the video
    let missing: i64 = gaps.iter().filter(|g| !g.2).map(|&(from, to, _)| (to.min(offset) - from.max(0)).max(0)).sum();
    offset - missing
}

/// Whether a moment `offset` seconds into the recording (wall clock) lies in a gap that wasn't filled in: the video
/// has nothing of it, and `video_offset` puts all of it where the video goes on.
pub fn in_cut(offset: i64, gaps: &[Gap]) -> bool {
    gaps.iter().any(|&(from, to, filled)| !filled && (from..to).contains(&offset))
}

/// The moment (seconds from the recording's start, wall clock) the video's second `video` shows: `video_offset`'s
/// inverse. A second where the video goes on after a cut is the cut's end, never inside it.
pub fn wall_offset(video: i64, gaps: &[Gap]) -> i64 {
    let mut cuts: Vec<(i64, i64)> = gaps.iter().filter(|g| !g.2).map(|&(from, to, _)| (from.max(0), to)).collect();
    cuts.sort_unstable();
    // in order, each cut that starts at or before where we are pushes the moment past its end
    cuts.into_iter().fold(video, |at, (from, to)| if from <= at { at.saturating_add((to - from).max(0)) } else { at })
}

/// The newest video a player following a capture gets, cut into parts of a segment (LL-HLS): a part ends at the
/// first frame `PART_CUT` seconds in, or at a keyframe. `PART_TARGET` is the longest one gets (15 fps and up), and a
/// player stays `PART_HOLD_BACK` behind the newest part.
pub const PART_CUT: f64 = 0.2;
pub const PART_TARGET: f64 = 0.3;
pub const PART_HOLD_BACK: f64 = 2.0;

/// A part of a segment: `len` bytes from `offset`, `duration` seconds; `independent` when it starts with a keyframe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TsPart {
    pub offset: u64,
    pub len: u64,
    pub duration: f64,
    pub independent: bool,
}

/// Parts of segments by file and whether it is closed, with the size they were read at.
pub type PartsCache = HashMap<(PathBuf, bool), (u64, Vec<TsPart>)>;

/// A frame of the stream parts follow: the TS packet its PES starts in, its decode time (90 kHz) and whether it is
/// a keyframe.
struct Frame {
    offset: u64,
    dts: u64,
    key: bool,
}

/// The frames of an MPEG-TS segment, of its first video stream (an audio-only one's first stream, every frame a
/// keyframe). A trailing packet still being written is left out.
fn ts_frames(ts: &[u8]) -> Vec<Frame> {
    let pes_starts = || {
        ts.as_chunks::<188>().0.iter().take_while(|p| p[0] == 0x47).enumerate().filter_map(|(i, p)| {
            let pid = u16::from(p[1] & 0x1f) << 8 | u16::from(p[2]);
            let adaptation = p[3] & 0x20 != 0;
            let pes = p.get(if adaptation { 5 + usize::from(p[4]) } else { 4 }..)?;
            // the first packet of a PES: start code, then the stream id
            (p[1] & 0x40 != 0 && pes.len() >= 14 && pes[..3] == [0, 0, 1]).then_some((
                i,
                pid,
                adaptation && p[4] > 0 && p[5] & 0x40 != 0,
                pes,
            ))
        })
    };
    let video = pes_starts().find(|(.., pes)| (0xe0..=0xef).contains(&pes[3])).map(|(_, pid, ..)| pid);
    let Some(track) = video.or_else(|| pes_starts().next().map(|(_, pid, ..)| pid)) else { return Vec::new() };
    pes_starts()
        .filter(|&(_, pid, ..)| pid == track)
        .filter_map(|(i, _, random_access, pes)| {
            // DTS where there is one, else PTS
            let at = if pes[7] >> 6 == 3 { pes.get(14..19)? } else { pes.get(9..14)? };
            let dts = (u64::from(at[0] >> 1) & 7) << 30
                | u64::from(at[1]) << 22
                | u64::from(at[2] >> 1) << 15
                | u64::from(at[3]) << 7
                | u64::from(at[4] >> 1);
            Some(Frame { offset: i as u64 * 188, dts, key: random_access || video.is_none() })
        })
        .collect()
}

/// Seconds from one decode time to a later one, past the 33-bit wrap too.
fn seconds(from: u64, to: u64) -> f64 {
    (to.wrapping_sub(from) & ((1 << 33) - 1)) as f64 / 90_000.0
}

/// The parts of a segment (`ts`). One still being written gives only those that are complete, the next one having
/// begun; a closed one (`length`, its duration) also its last.
pub fn ts_parts(ts: &[u8], length: Option<f64>) -> Vec<TsPart> {
    let frames = ts_frames(ts);
    let mut starts = vec![0];
    for (i, f) in frames.iter().enumerate().skip(1) {
        if f.key || seconds(frames[starts[starts.len() - 1]].dts, f.dts) >= PART_CUT {
            starts.push(i);
        }
    }
    // the first part takes the segment's first bytes too (its stream tables)
    let offset = |i: usize| if i == 0 { 0 } else { frames[i].offset };
    let mut parts: Vec<TsPart> = starts
        .windows(2)
        .map(|w| TsPart {
            offset: offset(w[0]),
            len: offset(w[1]) - offset(w[0]),
            duration: seconds(frames[w[0]].dts, frames[w[1]].dts),
            independent: frames[w[0]].key,
        })
        .collect();
    if let (Some(length), Some(&last)) = (length, starts.last())
        && !frames.is_empty()
    {
        let before: f64 = parts.iter().map(|p| p.duration).sum();
        let end = ts.len() as u64 / 188 * 188;
        parts.push(TsPart {
            offset: offset(last),
            len: end - offset(last),
            duration: (length - before).max(0.001),
            independent: frames[last].key,
        });
    }
    parts
}

/// The newest of a part still being captured: the parts of its last two closed segments by file name, and the
/// segment being written (`open`) with its parts so far. hls.js stops loading parts when its list starts in the
/// segment that just closed, before the next one has a part: two keep a whole segment before the edge.
#[derive(Debug, Default)]
pub struct Edge {
    pub closed: Vec<(String, Vec<TsPart>)>,
    pub open: String,
    pub open_parts: Vec<TsPart>,
}

/// What a player that has the playlist is sent again of it, in target durations before its end: the least LL-HLS allows.
const SKIP_BOUNDARY: u64 = 6;

/// How many of a playlist's segments, by their `lengths`, end more than `boundary` seconds before it does, which is `open`
/// seconds after the last of them.
fn before_boundary(lengths: &[f64], open: f64, boundary: f64) -> usize {
    let (mut before, mut after) = (lengths.len(), open);
    while before > 0 && after <= boundary {
        before -= 1;
        after += lengths[before];
    }
    before
}

/// A playlist for watching a recording while it runs: all parts in order, a discontinuity between them; the end
/// marker only once nothing more is coming. `folders` are the parts' `(folder name, entries)`; with an `edge`, the
/// last one's newest video is listed in parts too (LL-HLS), and a player asks for the next part before it exists.
/// That is a few times a second, and hours of segments are far more to send than the video: with `skip` those before
/// `SKIP_BOUNDARY` are only counted, for a player that has them (a playlist delta update). One that has ended is whole.
pub fn live_playlist(folders: &[(String, Vec<(f64, String)>)], edge: Option<&Edge>, ended: bool, skip: bool) -> String {
    let target = folders.iter().flat_map(|(_, e)| e).map(|(d, _)| d.ceil() as u64).max().unwrap_or(6);
    let mut out = format!("#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-TARGETDURATION:{target}\n");
    let boundary = target * SKIP_BOUNDARY;
    out += &format!(
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL={boundary},PART-HOLD-BACK={PART_HOLD_BACK}\n\
         #EXT-X-PART-INF:PART-TARGET={PART_TARGET}\n"
    );
    let mut skipped = 0;
    if skip && !ended {
        let lengths: Vec<f64> = folders.iter().flat_map(|(_, entries)| entries).map(|(length, _)| *length).collect();
        let open = edge.map_or(0.0, |e| e.open_parts.iter().map(|p| p.duration).sum());
        skipped = before_boundary(&lengths, open, boundary as f64);
    }
    if skipped > 0 {
        out += &format!("#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}\n");
    }
    let part_lines = |out: &mut String, folder: &str, name: &str, parts: &[TsPart]| {
        for p in parts {
            let independent = if p.independent { ",INDEPENDENT=YES" } else { "" };
            *out += &format!(
                "#EXT-X-PART:DURATION={:.3},URI=\"segments/{folder}/{name}\",BYTERANGE=\"{}@{}\"{independent}\n",
                p.duration, p.len, p.offset
            );
        }
    };
    let mut first = true;
    for (i, (folder, entries)) in folders.iter().enumerate() {
        let edge = edge.filter(|_| i == folders.len() - 1);
        if entries.is_empty() && edge.is_none_or(|e| e.open_parts.is_empty()) {
            continue;
        }
        let left_out = skipped.min(entries.len());
        skipped -= left_out;
        // it belongs to the first segment after it, and is left out with that
        if !first && left_out == 0 {
            out += "#EXT-X-DISCONTINUITY\n";
        }
        first = false;
        for (d, name) in &entries[left_out..] {
            if let Some((_, closed)) = edge.and_then(|e| e.closed.iter().find(|(n, _)| n == name)) {
                part_lines(&mut out, folder, name, closed);
            }
            out += &format!("#EXTINF:{d:.3},\nsegments/{folder}/{name}\n");
        }
        if let Some(edge) = edge {
            part_lines(&mut out, folder, &edge.open, &edge.open_parts);
        }
    }
    // hls.js takes the segment on the last line for the one being written: it would then list it twice, start over at the
    // next part, and count the hours left out twice
    out += if ended { "#EXT-X-ENDLIST\n" } else { "# more to come\n" };
    out
}

/// A length in streamlink's duration format, e.g. "1h2m5s".
pub fn hms(secs: i64) -> String {
    format!("{}h{}m{}s", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// How many milliseconds a download at `rate` bytes a second waits after `sent` bytes in `elapsed_ms`; rate 0 is no limit.
fn pause_for(sent: u64, elapsed_ms: u64, rate: u64) -> u64 {
    if rate == 0 {
        return 0;
    }
    let due = u128::from(sent) * 1000 / u128::from(rate);
    u64::try_from(due.saturating_sub(elapsed_ms.into())).unwrap_or(u64::MAX)
}

/// Paces a download at `rate` bytes a second, from the bytes passed on so far and the time in milliseconds.
pub struct Pace {
    rate: u64,
    since_ms: u64,
    sent: u64,
}

impl Pace {
    pub fn new(rate: u64, now_ms: u64) -> Self {
        Pace { rate, since_ms: now_ms, sent: 0 }
    }

    /// How long to wait after passing on `n` more bytes at `now_ms`. More than a second behind its allowance (a slow
    /// start, a stall), the count starts again from now: the time lost would otherwise pass at full speed.
    pub fn wait(&mut self, n: u64, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.since_ms);
        if self.rate > 0 && elapsed.saturating_sub(pause_for(self.sent, 0, self.rate)) > 1000 {
            (self.since_ms, self.sent) = (now_ms, 0);
        }
        self.sent += n;
        pause_for(self.sent, now_ms.saturating_sub(self.since_ms), self.rate)
    }
}

/// Gaps shorter than this aren't worth fetching from the VOD (it is cut in segments of a few seconds).
pub const MIN_BACKFILL_SECS: i64 = 3;

/// What streamlink's log says: Twitch ad breaks (it stops writing while it filters them out), and with
/// `--loglevel debug` each HLS segment it writes, by its media sequence number.
#[derive(Debug, PartialEq)]
pub enum LogEvent {
    AdStart,
    AdEnd,
    Segment(i64),
}

pub fn parse_streamlink_line(line: &str) -> Option<LogEvent> {
    if line.contains("Filtering out segments and pausing stream output") {
        Some(LogEvent::AdStart)
    } else if line.contains("Resuming stream output") {
        Some(LogEvent::AdEnd)
    } else {
        let n = line.split_once("Writing segment ")?.1.split(' ').next()?;
        n.parse().ok().map(LogEvent::Segment)
    }
}

/// No new segment for this long (outside an ad break) means the capture hangs.
pub const STALL_SECS: i64 = 60;

/// The longest an ad break excuses a capture that writes nothing. Twitch's take a few minutes at most; one whose end
/// streamlink never reports would hold the stall check off for good.
pub const AD_BREAK_SECS: i64 = 600;

/// `ad_since`: when the ad break began that the capture is in.
pub fn stalled(last_write: i64, ad_since: Option<i64>, now: i64) -> bool {
    let in_ad_break = ad_since.is_some_and(|since| now - since < AD_BREAK_SECS);
    !in_ad_break && now - last_write >= STALL_SECS
}

const GIB: u64 = 1 << 30;

#[derive(Debug, PartialEq)]
pub enum Disk {
    Ok,
    /// Recording, but the user should know.
    Low,
    /// Too little to start, or to go on.
    Full,
}

/// A capture that is running stops below this much room, half of what one needs to start (`disk`).
pub fn out_of_room(free: u64) -> bool {
    free < GIB
}

/// Whether `bytes` more would leave the disk `dir` is on less than a running capture needs, which would end every capture
/// on it. One that can't be read holds nothing back.
pub fn no_room_for(dir: &Path, bytes: u64) -> bool {
    fs4::statvfs(dir).is_ok_and(|st| out_of_room(st.available_space().saturating_sub(bytes)))
}

/// Whether the disk `dir` is on has too little room for a capture to start. What is only fetched (a past stream, what a
/// recording missed) stops then too, well before the captures beside it would have to (`out_of_room`).
pub fn full(dir: &Path) -> bool {
    fs4::statvfs(dir).is_ok_and(|st| disk(st.available_space()) == Disk::Full)
}

pub fn disk(free: u64) -> Disk {
    match free {
        f if f < 2 * GIB => Disk::Full,
        f if f < 20 * GIB => Disk::Low,
        _ => Disk::Ok,
    }
}

/// Whether a recording whose capture isn't running can be joined into its MP4: no schedule wants it any
/// more, or its stream has been over for `wait` seconds since its last part ended at `last_end`. Until
/// then the poller starts it again as a new part when the stream (or, on Twitch, a new
/// one) comes back. A channel that couldn't be checked has no `live_streams`: whether its stream is over
/// isn't known, so only a recording no schedule wants is joined.
pub fn finalize_ready(live_streams: Option<&[&str]>, stream_id: &str, wanted: bool, last_end: Option<i64>, now: i64, wait: i64) -> bool {
    !wanted || live_streams.is_some_and(|live| !live.contains(&stream_id) && last_end.is_none_or(|end| now - end >= wait))
}

/// Every segment of a recording: the parts' playlists give the lengths, the files' modification times when they were
/// written (live parts); VOD parts run from their start. Live parts stay in the order given, that of their captures, each
/// one's segments together as they were written: a capture that reads its first segments faster than real time dates them
/// early, as does a clock that was set back, which must not put them before what was recorded earlier. A VOD part goes
/// after the last live segment written by its start, which is inside a live part when it fills an ad break. An error when
/// a part's folder is there and can't be listed: the join deletes the parts afterwards, so a share that doesn't answer
/// must not pass for parts without segments. `skew` is how far the clock that dated the files is ahead (`clock_skew`).
pub fn segments(parts: &[(PathBuf, i64, bool)], skew: f64) -> std::io::Result<Vec<Segment>> {
    let (mut all, mut vod) = (Vec::new(), Vec::new());
    for (dir, started_at, from_vod) in parts {
        let mut out = Vec::new();
        let lengths: HashMap<String, f64> = listed(dir).into_iter().map(|(secs, name)| (name, secs)).collect();
        let files = segment_files(dir)?;
        let mut vod_clock = *started_at as f64;
        for path in files {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            // a segment still being written when the capture died isn't listed yet; its length is unknown
            let duration = lengths.get(name).copied().unwrap_or(0.0);
            let wall_start = if *from_vod {
                let start = vod_clock;
                vod_clock += duration;
                start
            } else {
                modified(&path).map_or(*started_at as f64, |at| at - skew) - duration
            };
            out.push(Segment { path, duration, wall_start });
        }
        if *from_vod && !out.is_empty() {
            vod.push(out);
        } else {
            all.extend(out);
        }
    }
    vod.sort_by(|a, b| a[0].wall_start.total_cmp(&b[0].wall_start));
    // never before the end of the VOD part before it, whose last segment often runs past what was asked for
    let mut next = 0;
    for part in vod {
        // a live segment's end is when it was written; a gap starts at a whole second, up to one before
        let after = |s: &Segment| s.wall_start + s.duration > part[0].wall_start + 2.0;
        let at = all[next..].iter().position(after).map_or(all.len(), |i| next + i);
        next = at + part.len();
        all.splice(at..at, part);
    }
    Ok(all)
}

/// A part's segment files in order; none for a folder that isn't there (a capture that never got so far).
fn segment_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut paths = entries.map(|entry| entry.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|p| p.extension().is_some_and(|x| x == "ts"));
    // a part of a week has more segments than five digits count
    paths.sort_by(|a, b| (a.as_os_str().len(), a).cmp(&(b.as_os_str().len(), b)));
    Ok(paths)
}

/// Adds to a part's playlist the segments it leaves out: the one a killed capture was writing, and all of them where ffmpeg,
/// told to end twice, or a power cut left it empty. Without their lengths they aren't played before the recording is saved,
/// and what goes by the video's time (chat, chapters) is off after them. Only for a part whose capture has ended.
pub fn list_the_rest(part: &Path) -> std::io::Result<()> {
    let files = segment_files(part)?;
    // what a power cut leaves may be zeros, which read as a file without a length
    let known: HashMap<String, f64> = listed(part).into_iter().filter(|(secs, _)| *secs > 0.0).map(|(secs, name)| (name, secs)).collect();
    if known.len() >= files.len() {
        return Ok(());
    }
    let mut playlist = String::from("#EXTM3U\n");
    for (i, file) in files.iter().enumerate() {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let secs = match known.get(name) {
            Some(secs) => Some(*secs),
            None => length(file, files.get(i + 1))?,
        };
        if let Some(secs) = secs {
            playlist += &format!("#EXTINF:{secs:.6},\n{name}\n");
        }
    }
    // on a full disk what it had stays
    let whole = part.join("index.m3u8.tmp");
    std::fs::write(&whole, playlist)?;
    std::fs::rename(whole, part.join("index.m3u8"))
}

/// How long a segment is, as ffmpeg lists it: up to where the `next` one begins, a part's last one to its last frame. None
/// without video.
fn length(segment: &Path, next: Option<&PathBuf>) -> std::io::Result<Option<f64>> {
    // the first frame comes right after the stream tables; a day's segments are far too much to read whole
    let begin = |file: &Path| -> std::io::Result<Option<u64>> {
        let mut head = Vec::new();
        std::fs::File::open(file)?.take(64 * 1024).read_to_end(&mut head)?;
        Ok(ts_frames(&head).first().map(|f| f.dts))
    };
    let end = match next {
        Some(next) => begin(next)?,
        None => ts_frames(&std::fs::read(segment)?).last().map(|f| f.dts),
    };
    Ok(begin(segment)?.zip(end).map(|(from, to)| seconds(from, to)))
}

fn modified(path: &Path) -> Option<f64> {
    let t = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64())
}

/// How many seconds the clock of the disk with the live part `part`, which began at `started_at`, is ahead of this
/// machine's: a network share dates files by its own, while parts and gaps go by this one's. None while a file is dated to
/// when it was written, give or take the two seconds FAT rounds to and `segments` allows for, nor where nothing can be
/// written, nor where the part's first segment tells that it is this machine's clock that is wrong now (`believed`).
pub fn clock_skew(part: &Path, started_at: i64) -> f64 {
    let Some(dir) = part.parent() else { return 0.0 };
    let clock = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64());
    let probe = dir.join("clock");
    let before = clock();
    let written = std::fs::write(&probe, "").ok().and_then(|()| modified(&probe));
    let after = clock();
    let _ = std::fs::remove_file(&probe);
    let skew = match written {
        Some(at) if at < before - 2.0 => at - before,
        Some(at) if at > after + 2.0 => at - after,
        _ => return 0.0,
    };
    let first = segment_files(part).ok().and_then(|files| modified(files.first()?));
    believed(skew, first, started_at)
}

/// `skew`, unless a part that began at `started_at` had its `first` segment written before that by it, or long after: a
/// machine without a clock of its own starts with an old time after a power cut, and the share it records on, whose clock
/// was right all along, then looks as far ahead.
fn believed(skew: f64, first: Option<f64>, started_at: i64) -> f64 {
    let took = first.map_or(0.0, |at| at - skew - started_at as f64);
    // an ad break may come before the first segment
    if (-10.0..=(AD_BREAK_SECS + STALL_SECS) as f64).contains(&took) { skew } else { 0.0 }
}

/// When a part's newest segment was last written (seconds since the epoch), to notice a capture that stopped writing.
/// Only that one is asked about: a day's part has over ten thousand, each a request of its own on a network share.
pub fn last_write(dir: &Path) -> Option<i64> {
    modified(segment_files(dir).ok()?.last()?).map(|t| t as i64)
}

/// Whether a part's capture wrote any video: a segment with data (ffmpeg starts the first one only once its input
/// sends some). What can't be read (a network share that is down) counts as video: dropping that part would lose it.
pub fn has_video(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .into_iter()
            .any(|e| e.and_then(|e| Ok(e.path().extension().is_some_and(|x| x == "ts") && e.metadata()?.len() > 0)).unwrap_or(true)),
        // a capture that never got a folder, in a recording folder that is there
        Err(e) => e.kind() != std::io::ErrorKind::NotFound || !dir.parent().is_some_and(Path::exists),
    }
}

/// The file in a part's folder with the number of its last YouTube segment (`note_last_segment`).
const LAST_SEGMENT: &str = "last_seq";

/// Its length: as many digits for each number, so the next one goes over it whole.
const LAST_SEGMENT_LEN: usize = 19;

/// Notes that a part's capture came to segment `n`, for the gap after it (`last_segment`). In a file, as in the database each
/// would be a commit that waits for the disk with everything else waiting for the database. Only the first one waits, so
/// that there is a number at all after a power cut. The later ones are then about as old as the video beside them, which
/// isn't waited for either: what is fetched goes on about where that ends.
pub fn note_last_segment(part: &Path, n: i64) -> std::io::Result<()> {
    use std::io::Write;
    let path = part.join(LAST_SEGMENT);
    let new = !path.exists();
    // never emptied first, which a power cut could leave it as
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    file.write_all(format!("{n:0LAST_SEGMENT_LEN$}").as_bytes())?;
    if new { file.sync_all() } else { Ok(()) }
}

/// The number of a part's last segment as far as it was noted. None where that isn't whole: part of a number is a wrong one.
pub fn last_segment(part: &Path) -> Option<i64> {
    std::fs::read_to_string(part.join(LAST_SEGMENT)).ok().filter(|n| n.len() == LAST_SEGMENT_LEN)?.parse().ok()
}

/// The size of a recording folder so far (its part folders' files).
pub fn folder_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .filter_map(Result::ok)
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_size(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

/// ffmpeg's concat list for the segments, quotes escaped, read with `CONCAT_INPUT`. A part's segments that follow
/// each other are one entry through the concat protocol, which keeps the timestamps the capture wrote: the concat
/// demuxer starts each entry where the one before ends by its longest stream, so a segment's video running a little
/// past its sound would leave a gap in the sound at every segment, and players running the sound on drift ahead.
pub fn concat_list(segments: &[Segment]) -> String {
    // the concat protocol separates files with `|`, which Tapedeck's own names never hold
    let joinable = |s: &Segment| !s.path.to_string_lossy().contains('|');
    segments
        .chunk_by(|a, b| a.path.parent() == b.path.parent() && joinable(a) && joinable(b))
        .flat_map(|run| run.chunks(SEGMENTS_PER_ENTRY))
        .map(|run| {
            let paths: Vec<_> = run.iter().map(|s| s.path.to_string_lossy()).collect();
            let entry = if paths.len() == 1 { paths[0].to_string() } else { format!("concat:{}", paths.join("|")) };
            format!("file '{}'\n", entry.replace('\'', "'\\''"))
        })
        .collect()
}

/// The most segments in one concat protocol entry: it opens all of them at once, and a process may usually have
/// 1024 files open. Between entries the sound may skip a few milliseconds, every 50 minutes.
const SEGMENTS_PER_ENTRY: usize = 500;

/// ffmpeg's input options for a `concat_list`, which the concat demuxer would refuse the concat protocol in.
pub const CONCAT_INPUT: [&str; 7] = ["-protocol_whitelist", "file,crypto,data,concat", "-f", "concat", "-safe", "0", "-i"];

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(name: &str, wall_start: f64, duration: f64) -> Segment {
        Segment { path: PathBuf::from(name), duration, wall_start }
    }

    #[test]
    fn paces_a_download() {
        // 2 MB at 1 MB/s take 2 s: half a second in, 1.5 s are left; late already, no wait
        assert_eq!(pause_for(2_000_000, 500, 1_000_000), 1500);
        assert_eq!(pause_for(2_000_000, 2500, 1_000_000), 0);
        assert_eq!(pause_for(2_000_000, 0, 0), 0);
        assert_eq!(pause_for(u64::MAX, 0, 1), u64::MAX);
    }

    #[test]
    fn paces_again_after_a_stall() {
        let mut pace = Pace::new(1_000_000, 0);
        assert_eq!(pace.wait(1_000_000, 0), 1000);
        assert_eq!(pace.wait(1_000_000, 1000), 1000);
        // a minute without data earns nothing: the next megabytes take their second each again
        assert_eq!(pace.wait(1_000_000, 62_000), 1000);
        assert_eq!(pace.wait(1_000_000, 63_000), 1000);
        // up to a second behind is made up
        assert_eq!(pace.wait(1_000_000, 64_800), 200);
        assert_eq!(Pace::new(0, 0).wait(5_000_000, 0), 0);
    }

    #[test]
    fn parses_segment_playlists() {
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:9\n#EXTINF:8.066667,\nseg00000.ts\n#EXTINF:6.000000,\nseg00001.ts\n#EXT-X-ENDLIST\n";
        assert_eq!(parse_playlist(text), [(8.066667, "seg00000.ts".to_string()), (6.0, "seg00001.ts".to_string())]);
    }

    #[test]
    fn maps_wall_clock_to_video_time_across_gaps() {
        // 1000–1012 recorded, a gap until 1030, then 1030–1036
        let segs = [seg("a", 1000.0, 6.0), seg("b", 1006.0, 6.0), seg("c", 1030.0, 6.0)];
        assert_eq!(media_time(&segs, 999.0), 0.0);
        assert_eq!(media_time(&segs, 1008.0), 8.0);
        assert_eq!(media_time(&segs, 1020.0), 12.0); // inside the gap: where the video goes on
        assert_eq!(media_time(&segs, 1033.0), 15.0);
        assert_eq!(media_time(&segs, 2000.0), 18.0);
    }

    #[test]
    fn weighs_streamlinks_lines() {
        use crate::logs::Level;
        assert_eq!(streamlink_level("[stream.hls][debug] Segment 12 complete"), Level::Debug);
        assert_eq!(streamlink_level("[cli][info] Opening stream: 1080p60 (hls)"), Level::Info);
        assert_eq!(streamlink_level("[stream.hls][warning] Encountered a stream discontinuity"), Level::Warn);
        assert_eq!(streamlink_level("error: No playable streams found on this URL"), Level::Warn);
    }

    #[test]
    fn leaves_unfilled_gaps_out_of_video_offsets() {
        let gaps = [(100, 130, false), (200, 260, true), (300, 310, false)];
        assert_eq!(video_offset(50, &gaps), 50);
        assert_eq!(video_offset(115, &gaps), 100); // inside a gap: where the video goes on
        assert!(in_cut(115, &gaps) && !in_cut(130, &gaps) && !in_cut(99, &gaps));
        assert!(!in_cut(230, &gaps), "a filled gap is in the video");
        assert!(in_cut(-5, &[(-30, 0, false)]), "a missed start");
        assert_eq!(video_offset(250, &gaps), 220); // a filled gap stays in the video
        assert_eq!(video_offset(400, &gaps), 360);
        assert_eq!(video_offset(60, &[(-30, 0, false), (10, 20, false)]), 50); // an unfilled missed start is before the video
    }

    #[test]
    fn wall_offset_undoes_video_offset() {
        let g = [(-30, 0, false), (100, 160, false), (300, 320, true), (400, 430, false)];
        for v in 0..600 {
            assert_eq!(video_offset(wall_offset(v, &g), &g), v, "{v}");
            assert!(!in_cut(wall_offset(v, &g), &g), "{v}");
        }
        assert_eq!(wall_offset(99, &g), 99);
        assert_eq!(wall_offset(100, &g), 160); // after the cut, not in it
        assert_eq!(wall_offset(340, &g), 430);
    }

    #[test]
    fn writes_live_playlists() {
        let parts =
            vec![("p1".to_string(), vec![(6.0, "seg00000.ts".to_string())]), ("p2".to_string(), vec![(5.5, "seg00000.ts".to_string())])];
        let running = live_playlist(&parts, None, false, false);
        assert!(running.contains("segments/p1/seg00000.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:5.500,\nsegments/p2/seg00000.ts"));
        assert!(!running.contains("ENDLIST"));
        assert!(running.ends_with("seg00000.ts\n# more to come\n"), "never with a segment, as hls.js would misread it");
        assert!(live_playlist(&parts, None, true, false).ends_with("seg00000.ts\n#EXT-X-ENDLIST\n"));
    }

    /// A TS packet of `pid` starting a PES of `stream` at `dts` (90 kHz), a keyframe when `key`.
    fn pes_packet(pid: u16, stream: u8, dts: u64, key: bool) -> Vec<u8> {
        let stamp = |flag: u8, t: u64| {
            [flag << 4 | ((t >> 29) as u8 & 0x0e) | 1, (t >> 22) as u8, ((t >> 14) as u8 & 0xfe) | 1, (t >> 7) as u8, ((t << 1) as u8) | 1]
        };
        let mut p = vec![0x47, 0x40 | (pid >> 8) as u8, pid as u8];
        if key {
            p.extend([0x30, 1, 0x40]); // adaptation field: random access
        } else {
            p.push(0x10);
        }
        p.extend([0, 0, 1, stream, 0, 0, 0x80, 0xc0, 10]);
        p.extend(stamp(3, dts + 3000));
        p.extend(stamp(1, dts));
        p.resize(188, 0xff);
        p
    }

    #[test]
    fn cuts_the_newest_video_into_parts() {
        // a table packet, then video at 30 fps with a keyframe every 2 s and audio between the frames
        let mut ts = vec![0x47, 0x40, 0, 0x10];
        ts.resize(188, 0xff);
        for frame in 0..75u64 {
            ts.extend(pes_packet(0x100, 0xe0, frame * 3000, frame % 60 == 0));
            ts.extend(pes_packet(0x101, 0xc0, frame * 3000, false));
        }
        ts.extend(&[0x47, 0x41, 0x00]); // a packet still being written
        let parts = ts_parts(&ts, None);
        let frame = |n: u64| 188 + n * 376;
        assert_eq!(parts[0], TsPart { offset: 0, len: frame(6), duration: 0.2, independent: true });
        assert_eq!((parts[1].offset, parts[1].independent), (frame(6), false));
        // a keyframe begins a part of its own, whatever the one before it had
        assert_eq!((parts[9].offset, parts[9].duration, parts[9].independent), (frame(54), 0.2, false));
        assert_eq!((parts[10].offset, parts[10].len, parts[10].independent), (frame(60), frame(66) - frame(60), true));
        // the part being written isn't listed until the one after it begins
        assert_eq!(parts.len(), 12);
        assert_eq!(parts.last().unwrap().offset + parts.last().unwrap().len, frame(72));

        // once closed, its last part runs to the end
        let closed = ts_parts(&ts, Some(2.5));
        assert_eq!(closed.len(), 13);
        assert_eq!((closed[12].offset, closed[12].len), (frame(72), ts.len() as u64 / 188 * 188 - frame(72)));
        assert!((closed.iter().map(|p| p.duration).sum::<f64>() - 2.5).abs() < 1e-9);

        // audio only: every part can start playback
        let audio: Vec<u8> = (0..20u64).flat_map(|n| pes_packet(0x101, 0xc0, n * 1920, false)).collect();
        assert!(ts_parts(&audio, None).iter().all(|p| p.independent));
        assert!(ts_parts(b"not a stream", None).is_empty());
    }

    #[test]
    fn lists_the_newest_video_in_parts() {
        let parts = vec![("p1".to_string(), vec![(6.0, "seg00000.ts".to_string())]), ("p2".to_string(), vec![])];
        let part = |offset, independent| TsPart { offset, len: 100, duration: 0.2, independent };
        let edge = Edge { closed: vec![], open: "seg00000.ts".into(), open_parts: vec![part(0, true), part(100, false)] };
        let playlist = live_playlist(&parts, Some(&edge), false, false);
        assert!(
            playlist.contains(
                "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=36,PART-HOLD-BACK=2\n#EXT-X-PART-INF:PART-TARGET=0.3\n"
            )
        );
        // p2 has no closed segment yet: its open one follows the discontinuity in parts alone
        assert!(playlist.ends_with(
            "#EXTINF:6.000,\nsegments/p1/seg00000.ts\n#EXT-X-DISCONTINUITY\n\
             #EXT-X-PART:DURATION=0.200,URI=\"segments/p2/seg00000.ts\",BYTERANGE=\"100@0\",INDEPENDENT=YES\n\
             #EXT-X-PART:DURATION=0.200,URI=\"segments/p2/seg00000.ts\",BYTERANGE=\"100@100\"\n# more to come\n"
        ));
        // closed segments keep their parts before their own line
        let one = vec![("p1".to_string(), vec![(6.0, "seg00000.ts".to_string()), (6.0, "seg00001.ts".to_string())])];
        let edge = Edge { closed: vec![("seg00001.ts".into(), vec![part(0, true)])], open: "seg00002.ts".into(), ..edge };
        assert!(live_playlist(&one, Some(&edge), false, false).contains(
            "#EXTINF:6.000,\nsegments/p1/seg00000.ts\n#EXT-X-PART:DURATION=0.200,URI=\"segments/p1/seg00001.ts\",BYTERANGE=\"100@0\",INDEPENDENT=YES\n#EXTINF:6.000,\nsegments/p1/seg00001.ts\n"
        ));
    }

    #[test]
    fn leaves_out_what_a_player_has_of_the_playlist() {
        let part = |name: &str, count: usize| (name.to_string(), (0..count).map(|n| (6.0, format!("seg{n:05}.ts"))).collect::<Vec<_>>());
        let newest = TsPart { offset: 0, len: 100, duration: 0.2, independent: true };
        let edge = Edge { open: "open.ts".into(), open_parts: vec![newest], ..Default::default() };
        // the segments a playlist lists, each with whether it comes after a discontinuity
        let segments = |playlist: &str| {
            let mut found = Vec::new();
            let mut breaks = false;
            for line in playlist.lines() {
                match line {
                    "#EXT-X-DISCONTINUITY" => breaks = true,
                    line if !line.starts_with('#') => found.push((line.to_string(), std::mem::take(&mut breaks))),
                    _ => {}
                }
            }
            found
        };
        // of segments of 6 s, the last ending 0.2 s before the end, six end at most 36 s before it
        for (why, parts, skipped) in [
            ("a discontinuity in what stays", vec![part("p1", 100), part("p2", 3)], 97),
            ("one right before what stays", vec![part("p1", 97), part("p2", 6)], 97),
            ("one that goes with the segment it belongs to", vec![part("p1", 96), part("p2", 7)], 97),
            ("whole parts", vec![part("p1", 10), part("v2", 4), part("p3", 20)], 28),
        ] {
            let whole = live_playlist(&parts, Some(&edge), false, false);
            let delta = live_playlist(&parts, Some(&edge), false, true);
            assert!(!whole.contains("EXT-X-SKIP"), "{why}");
            assert_eq!(delta.matches(&format!("#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}\n")).count(), 1, "{why}: {delta}");
            assert_eq!(segments(&delta), segments(&whole)[skipped..], "{why}");
            assert!(delta.ends_with(&whole[whole.find("#EXT-X-PART:").unwrap()..]), "{why}: the newest video is in both");
        }
        // nothing to leave out yet, and one that has ended comes whole whatever is asked for
        for (count, ended) in [(6, false), (100, true)] {
            let parts = [part("p1", count)];
            assert_eq!(live_playlist(&parts, None, ended, true), live_playlist(&parts, None, ended, false), "{count}");
        }
    }

    #[test]
    fn notices_segments_ad_breaks_and_stalls() {
        assert_eq!(parse_streamlink_line("[stream.hls][debug] Writing segment 196072 to output"), Some(LogEvent::Segment(196072)));
        assert_eq!(parse_streamlink_line("[stream.hls][debug] Segment 196072 complete"), None);
        assert_eq!(parse_streamlink_line("[stream.hls][info] Filtering out segments and pausing stream output"), Some(LogEvent::AdStart));
        assert_eq!(parse_streamlink_line("[stream.hls][info] Resuming stream output"), Some(LogEvent::AdEnd));
        assert_eq!(parse_streamlink_line("[cli][info] Opening stream: 1080p60 (hls)"), None);
        assert!(!stalled(100, None, 159));
        assert!(stalled(100, None, 160));
        assert!(!stalled(100, Some(100), 400)); // nothing is written during an ad break
        assert!(stalled(100, Some(100), 700)); // one that never ends is no ad break
    }

    #[test]
    fn decides_disk_and_finalizing() {
        assert_eq!(disk(1 << 30), Disk::Full);
        assert_eq!(disk(10 << 30), Disk::Low);
        assert_eq!(disk(100 << 30), Disk::Ok);
        assert!(out_of_room((1 << 30) - 1) && !out_of_room(1 << 30));
        let ready =
            |live: &[&str], wanted: bool, ended_ago: i64| finalize_ready(Some(live), "s1", wanted, Some(1000 - ended_ago), 1000, 300);
        assert!(!ready(&["s1"], true, 400)); // still live and wanted: next part
        assert!(ready(&[], true, 300)); // stream over for the whole wait
        assert!(!ready(&[], true, 299)); // it may still come back
        assert!(ready(&["s2"], true, 300)); // a new stream started and the wait is over
        assert!(ready(&["s1"], false, 0)); // schedule removed or stopped: at once
        assert!(!ready(&["s2", "s1"], true, 400)); // live next to another stream of the channel
        assert!(finalize_ready(Some(&[]), "s1", true, None, 1000, 300)); // no part ended (closed at startup)
        // a channel that couldn't be checked: its stream may still be on, however long ago the part ended
        assert!(!finalize_ready(None, "s1", true, Some(0), 1000, 300));
        assert!(finalize_ready(None, "s1", false, Some(999), 1000, 300)); // but nothing waits for one no schedule wants
    }

    #[test]
    fn orders_segments_by_when_they_were_shown() {
        const T0: i64 = 1_800_000_000;
        // a part's folder, when it began, whether it is from the VOD, and how long each segment is and when it was written
        type Part<'a> = (&'a str, i64, bool, &'a [(u32, i64)]);
        // how far the clock that dated the files is ahead, the parts, and `folder/number@start` of their segments in order;
        // all in seconds from T0
        let cases: &[(&str, i64, &[Part], &str)] = &[
            (
                // The second capture read its first 8 s at once, so they seem to start before the first part's last segment.
                // The third began after a power cut, on a machine whose clock had fallen behind.
                "a part stays together",
                0,
                &[
                    ("p1", 0, false, &[(6, 6), (6, 12)]),
                    ("p2", 12, false, &[(8, 13), (6, 19)]),
                    ("p3", -306, false, &[(6, -300), (6, -294)]),
                ],
                "p1/0@0 p1/1@6 p2/0@5 p2/1@13 p3/0@-306 p3/1@-300",
            ),
            (
                // the VOD's segments are longer: what fills in the start runs 4 s past the beginning of the pre-roll's
                "a VOD fills in the start, a pre-roll, a 60 s ad break inside a live part and the time after it",
                0,
                &[
                    ("tail", 84, true, &[(6, 0)]),
                    ("live", 0, false, &[(6, 6), (6, 12), (6, 78), (6, 84)]),
                    ("ad", 12, true, &[(30, 0), (30, 0)]),
                    ("pre", -6, true, &[(6, 0)]),
                    ("start", -22, true, &[(10, 0), (10, 0)]),
                ],
                "start/0@-22 start/1@-12 pre/0@-6 live/0@0 live/1@6 ad/0@12 ad/1@42 live/2@72 live/3@78 tail/0@84",
            ),
            (
                "a VOD between two live parts, on a share whose clock is 90 s behind",
                -90,
                &[
                    ("p1", 0, false, &[(6, 6), (6, 12)]),
                    ("p2", 30, false, &[(6, 36), (6, 42)]),
                    ("v3", 12, true, &[(6, 0), (6, 0), (6, 0)]),
                ],
                "p1/0@0 p1/1@6 v3/0@12 v3/1@18 v3/2@24 p2/0@30 p2/1@36",
            ),
        ];
        for (n, (why, skew, parts, expected)) in cases.iter().enumerate() {
            let root = crate::test_path(&format!("order{n}"));
            let mut dirs = Vec::new();
            for (name, start, from_vod, segments) in *parts {
                let dir = root.join(name);
                std::fs::create_dir_all(&dir).unwrap();
                let mut listed = String::new();
                for (i, (secs, written)) in segments.iter().enumerate() {
                    listed += &format!("#EXTINF:{secs}.0,\nseg{i:05}.ts\n");
                    let file = std::fs::File::create(dir.join(format!("seg{i:05}.ts"))).unwrap();
                    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs((T0 + written + skew) as u64)).unwrap();
                }
                std::fs::write(dir.join("index.m3u8"), listed).unwrap();
                dirs.push((dir, T0 + start, *from_vod));
            }
            let order: Vec<String> = segments(&dirs, *skew as f64)
                .unwrap()
                .iter()
                .map(|seg| {
                    let part = seg.path.parent().unwrap().file_name().unwrap().to_string_lossy();
                    let number = seg.path.file_stem().unwrap().to_string_lossy().trim_start_matches("seg").parse::<u32>().unwrap();
                    format!("{part}/{number}@{}", seg.wall_start - T0 as f64)
                })
                .collect();
            assert_eq!(order.join(" "), *expected, "{why}");
        }
    }

    #[test]
    fn keeps_the_order_past_five_digit_segments() {
        let part = crate::test_dir("long-part");
        let names = ["seg10000.ts", "seg99999.ts", "seg100000.ts"];
        for name in names {
            std::fs::write(part.join(name), "").unwrap();
        }
        let order: Vec<PathBuf> = segments(&[(part.clone(), 0, false)], 0.0).unwrap().into_iter().map(|seg| seg.path).collect();
        assert_eq!(order, names.map(|name| part.join(name)));
    }

    #[test]
    fn asks_only_the_newest_segment_when_it_was_written() {
        let part = crate::test_dir("last-write");
        assert_eq!(last_write(&part), None);
        for (name, at) in [("seg00000.ts", 300), ("seg00001.ts", 200), ("index.m3u8", 400)] {
            let file = std::fs::File::create(part.join(name)).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(at)).unwrap();
        }
        assert_eq!(last_write(&part), Some(200));
    }

    #[test]
    fn notes_a_parts_last_segment_beside_its_video() {
        let part = crate::test_dir("last-segment");
        assert_eq!(last_segment(&part), None);
        for n in [9, 10, 12_345] {
            note_last_segment(&part, n).unwrap();
            assert_eq!(last_segment(&part), Some(n));
        }
        // it is no video, and isn't joined
        assert!(!has_video(&part) && last_write(&part).is_none());
        assert_eq!(segments(&[(part.clone(), 0, false)], 0.0).unwrap(), []);
        // what a power cut can leave: nothing in it, zeros where it was to go, and less than a number
        for left in ["", "\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0", "00000000000000"] {
            std::fs::write(part.join(LAST_SEGMENT), left).unwrap();
            assert_eq!(last_segment(&part), None, "{left:?}");
        }
    }

    #[test]
    fn believes_a_shares_clock_only_where_its_files_do() {
        // a share 900 s ahead, or 90 s behind, wrote the first segment 6 s after the part began
        assert_eq!((super::believed(900.0, Some(1906.0), 1000), super::believed(-90.0, Some(916.0), 1000)), (900.0, -90.0));
        // that one's time was right: it is this machine's clock that is 900 s behind now, or an hour ahead
        assert_eq!((super::believed(900.0, Some(1006.0), 1000), super::believed(-3600.0, Some(1006.0), 1000)), (0.0, 0.0));
        assert_eq!(super::believed(900.0, None, 1000), 900.0);
        // the disk these tests write to goes by this machine's clock
        assert_eq!(clock_skew(&crate::test_dir("clock").join("p1"), 0), 0.0);
    }

    #[test]
    fn tells_parts_with_video_from_empty_ones() {
        let dir = crate::test_path("has-video");
        assert!(!has_video(&dir)); // the capture never got so far as a folder
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seg00000.ts"), "").unwrap();
        assert!(!has_video(&dir));
        std::fs::write(dir.join("seg00000.ts"), "x").unwrap();
        assert!(has_video(&dir));
        // no recording folder either (a share that went away): it may well have video
        assert!(has_video(&dir.join("gone").join("p2")));
    }

    #[cfg(unix)]
    #[test]
    fn a_part_that_cannot_be_listed_is_not_one_without_segments() {
        use std::os::unix::fs::PermissionsExt;
        let part = crate::test_path("unlistable-part").join("p1");
        // never made: no segments
        assert!(segments(&[(part.clone(), 0, false)], 0.0).unwrap().is_empty());
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("seg00000.ts"), "x").unwrap();
        assert_eq!(segments(&[(part.clone(), 0, false)], 0.0).unwrap().len(), 1);
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unlistable = segments(&[(part.clone(), 0, false)], 0.0);
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(unlistable.is_err());
    }

    #[test]
    fn formats_streamlink_durations() {
        assert_eq!(hms(5), "0h0m5s");
        assert_eq!(hms(3725), "1h2m5s");
    }

    #[test]
    fn joins_a_parts_segments_as_one_entry() {
        let list = concat_list(&[
            seg("/r/1/seg00000.ts", 0.0, 6.0),
            seg("/r/1/seg00001.ts", 6.0, 6.0),
            seg("/r/2/seg00000.ts", 60.0, 6.0),
            seg("/r/1/seg00002.ts", 70.0, 6.0), // after another part's in wall-clock time: an entry of its own
            seg("/r/a|b/seg00000.ts", 80.0, 6.0),
            seg("/r/a|b/seg00001.ts", 86.0, 6.0),
            seg("/r/it's/seg00000.ts", 92.0, 6.0),
        ]);
        assert_eq!(
            list,
            "file 'concat:/r/1/seg00000.ts|/r/1/seg00001.ts'\nfile '/r/2/seg00000.ts'\nfile '/r/1/seg00002.ts'\n\
             file '/r/a|b/seg00000.ts'\nfile '/r/a|b/seg00001.ts'\nfile '/r/it'\\''s/seg00000.ts'\n"
        );
        // a long part: no entry opens more files at once than a process may
        let long: Vec<_> = (0..1100).map(|i| seg(&format!("/r/1/seg{i:05}.ts"), i as f64 * 6.0, 6.0)).collect();
        let entries: Vec<usize> = concat_list(&long).lines().map(|l| l.matches(".ts").count()).collect();
        assert_eq!(entries, [500, 500, 100]);
    }
}
