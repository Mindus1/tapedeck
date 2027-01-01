import type { Platform } from "./services";
import { pushSubscription, pushTurn } from "./push";

// A viewer's copy leaves out the paths, the proxy, the naming templates and log_level, which only Settings reads.
export type Settings = {
  nfo_export: boolean;
  client_id: string;
  client_secret_set: boolean;
  oauth_token_set: boolean;
  poll_interval_secs: number;
  download_path: string;
  // the root folders besides the download path, for services and channels to record into (Rules.root), each with
  // how many recordings are in it
  root_folders: { path: string; recordings: number }[];
  qualities: string[];
  youtube_qualities: string[];
  kick_qualities: string[];
  other_qualities: string[];
  twitch_account: string | null; // connected with the device-code login
  youtube_cookies: { expires: number | null } | null; // a member's sign-in; no expiry for session cookies
  // why the last poll failed: Twitch's, YouTube's while none of its channels can be checked, Kick's
  twitch_error: string | null;
  youtube_error: string | null;
  kick_error: string | null;
  kick_token_set: boolean; // a Kick account's session token, for importing its follows
  // where new recordings go below the download path; the backend fills the tags (POST /naming/preview)
  filename_template: string;
  folder_template_twitch: string;
  folder_template_youtube: string; // "": no folders
  folder_template_kick: string;
  folder_template_other: string;
  folder_templates: Record<Platform, string>; // the added services'
  naming_tags: string[];
  log_level: LogLevel; // what the server's log keeps; debug adds every command run
  max_recordings: number | null; // streams recorded at once; null: no limit
  download_rate_mb: number | null; // MB/s for each VOD download and backfill; null: no limit
};

// A service channels are on, and what it can do (GET /services).
export type Service = {
  id: Platform;
  name: string;
  prefix: string; // what its channels' keys start with, "yt:"; "" for Twitch's
  hosts: string[];
  channel_url: string | null; // a channel's page, with {channel} for its key without the prefix; its own `url` comes first
  qualities: string[];
  built_in: boolean;
  chat: boolean; // its chat is saved, so its channels can be simulcast twins
  vods: boolean; // keeps past streams
  search: boolean; // by name
  announced: boolean; // its channels announce streams
  from_start: boolean; // recorded from the stream's start unless the rules say otherwise
  categories: boolean;
  icon?: ServiceIcon; // an added service's own mark
  held?: Record<string, Text>; // what to call the reasons a stream is on but can't be recorded; added services' only
  problem: Text | null; // why an added service's checks fail
  update: string | null; // the version of an added service's update that waits to be installed
};

// An SVG path on a 24 by 24 grid, and its color as #rrggbb.
export type ServiceIcon = { path: string; color: string | null };

// A text that comes from an extension: one for every language, or one for each ("en", "de").
export type Text = string | Record<string, string>;

// An added service's own side, for admins (GET /extensions).
export type Extension = {
  id: Platform;
  name: string;
  version: string;
  catalog: string | null; // the address of the one it came from; null: put in its folder by hand
  auto_update: boolean; // whether its updates are installed without anyone asking
  about: Text | null;
  problem: Text | null; // why its checks fail, or what is only partly working
  // value: a proxy's without its password, a secret's never
  settings: { key: string; type: "text" | "secret" | "proxy"; label: Text; hint: Text | null; value: string | null; set: boolean }[];
};
export type Extensions = { installed: Extension[]; broken: { id: string; why: string }[]; catalogs: string[]; changed: Record<string, string> };
// What a catalog has (GET /extensions/available), or why it can't be read.
export type Shelf = {
  address: string;
  name: string | null;
  error: string | null;
  state: "signed" | "unsigned" | "changed" | null; // changed: not with the key it had, so nothing is installed from it
  key: string | null; // the catalog's own, or its fingerprint if it is too long to read
  verified: boolean; // signatures were checked with it and fit
  remembered: string | null; // the one it had, if it has changed
  extensions: {
    id: Platform;
    name: string;
    icon: ServiceIcon | null;
    description: Text | null;
    homepage: string | null;
    version: string | null; // the newest this Tapedeck can run
    changes: Text | null;
    refused: string | null; // why it can't be installed
    installed: string | null; // the version that is, from this catalog
    newer: boolean;
  }[];
};

// Twitch is usable: an app with its secret, or a connected account standing in for the secret.
export const twitchConnected = (s: Settings) => !!s.client_id && (s.client_secret_set || !!s.twitch_account);

// Facts for the settings overview.
export type System = {
  version: string;
  commit: string | null; // Docker images only
  tools: { name: string; installed: boolean; version: string | null; updatable: boolean }[];
  backup_exported_at: number | null;
  sessions: number; // logged-in browsers
  proxy_header: string | null;
  trusted_proxies: string[]; // the only addresses the proxy's header counts from; empty: every one
  config_dir: string;
  in_image: boolean; // the Docker image, whose tools are updated with it
  root_in_image: boolean; // the Docker image runs Tapedeck as root, without PUID/PGID
};

// What PyPI has of a tool, from /system/tools/check.
export type ToolCheck = { name: string; installed: string | null; latest: string; newer: boolean };

export type ScheduleKind = "current" | "next" | "always" | "planned";

// Days a "planned" schedule records on. Dates are YYYY-MM-DD, weekdays 1 = Monday … 7 = Sunday.
export type Plan = {
  dates: string[];
  weekly: { weekdays: number[]; every: number; start: string } | null;
  monthly: { weekdays: number[]; nth: number[] } | null; // nth: 1 … 4, -1 = last
  announced?: boolean; // also the days the channel announced streams on
};

// A channel's rules for starting recordings (every-stream and planned schedules only) and its options.
export type Rules = {
  games: string[];
  exclude: string[]; // words in the title; empty: the service's
  no_exclude: boolean; // a channel's: no such words at all, whatever its service sets
  pause: boolean | null; // pause a running recording while its title has one of them; null: the service's default, else off
  pause_minutes: number | null; // how long it records on after such a word appears; null: 5
  hours: [number, number] | null; // local, from included, to not; may wrap midnight
  min_minutes: number | null; // a channel's 0: none, whatever its service sets
  resume_minutes: number | null; // how long a recording waits for the stream to come back; null: 5
  // null: the service's default, else on for chat, the global setting for transcribe, on for YouTube for from_start
  chat: boolean | null;
  transcribe: boolean | null;
  transcode: boolean | null; // without being asked; null: the service's default, else the global setting
  raids: boolean | null;
  from_start: boolean | null;
  twins: string[]; // the same streams on other platforms (one each), whose chat is saved too
  track_titles: boolean | null; // list the stream's titles on its recordings' pages; null: the service's default, else off
  root: string | null; // the root folder its recordings go into; null, or one that is no root any more: the download path
  priority?: number | null; // who gets a slot at the recording limit: 1 high, -1 low; null or 0: normal
  // how its recordings are transcoded; null: the service's default, else Settings' (StorageSettings)
  transcode_codec: "av1" | "hevc" | null;
  transcode_encoder: string | null; // "": the first that works
  transcode_args: string | null; // the picked encoder's quality arguments; "": its own
  transcode_same: boolean | null;
};
// How recordings are transcoded at a level: codec ("" off), encoder ("" the first that works), its arguments ("" its own)
export type Transcoding = { codec: string; encoder: string; args: string; same: boolean };
// a channel's own, its service's, and how its service and Settings transcode what it leaves unset
export type RulesWithDefaults = Rules & { defaults: Rules; transcoding: Transcoding };

export type Usual = { weekdays: number[]; at: string }; // when a channel usually goes live
export type Announced = { start: number; end: number | null; title: string; category: string | null };

export type NotifyTarget = {
  kind: "ntfy" | "discord" | "telegram" | "webhook";
  url: string;
  chat_id: string;
  events: ("live" | "saved" | "problems")[];
  // only about these services' channels and these channels; neither: about all
  services: Platform[];
  channels: string[];
};

export type Schedule = {
  login: string;
  display_name: string;
  profile_image_url: string | null;
  kind: ScheduleKind;
  quality: string;
  plan: Plan | null;
  recording: boolean;
  paused: boolean;
  // the channel's recordings outside the trash, their size and length so far
  recordings: number;
  bytes: number;
  seconds: number; // of the streams, from when they went live
  video_seconds: number; // what the videos have
  twins: string[]; // its simulcast twins, whose chat is saved with its recordings
  url?: string; // its own address: another site's, or the page its extension names
};

// Seconds from the start of the recording.
export type Chapter = { start: number; end: number; title: string };

type Progress = { step: "fetching" | "joining" | "clipping" | "trimming" | "archiving" | "moving" | "downloading"; percent: number };

export type LogLevel = "error" | "warn" | "info" | "debug";
export type LogLine = { seq: number; at: number; level: LogLevel; text: string }; // seq counts up from the server's start

// args: its quality arguments; original_resolution: null for transcodes from before it was kept
export type Transcode = { encoder: string; args: string; original_bytes: number; original_resolution: string | null };

// How a recording that isn't saved yet is getting on.
export type LiveState = {
  capturing: boolean; // false between two parts (a crash, a private show)
  held: string | null; // why its stream is on but can't be recorded, as its service calls it (heldText)
  idle_since: number | null; // while nothing is captured: since when (its last part's end), where the video so far ends
  saved_at: number | null; // when it is saved unless its stream comes back
  limited: boolean; // the recording limit holds it back: it goes on when a slot is free
  disk_full: boolean; // it is `limited`, and its disk has no room for it either
  pause_word: string | null; // the word in its title its channel's rules pause it for: while it runs out, and while paused
  pause_at: number | null; // while it runs out: when the capture pauses
};

export type Recording = LiveState & {
  login: string;
  stream_id: string; // the Twitch stream or YouTube video

  display_name: string;
  quality: string;
  started_at: number;
  history_id: number;
  bytes: number | null; // file size so far
  // as of the last poll
  title: string | null;
  game_name: string | null;
  viewer_count: number | null;
  stream_started_at: number | null; // left out where it can't be trusted
  missing: number; // seconds the video lacks so far
  starred: boolean; // by the asking viewer
  chapters: Chapter[];
  progress: Progress | null; // fetching what it missed (YouTube)
  profile_image_url: string | null;
};

export type HistoryStatus = "recording" | "processing" | "done" | "failed";

export type HistoryEntry = {
  id: number;
  login: string;
  stream_id: string | null;
  display_name: string;
  title: string | null;
  quality: string | null; // what was asked for, e.g. best
  resolution: string | null; // the saved video's, e.g. 1080p60
  file: string | null;
  started_at: number;
  ended_at: number | null;
  bytes: number | null;
  status: HistoryStatus;
  error: string | null;
  // what its files are going through: fetching what the capture missed (while recording too), joining, a clip being cut, or
  // a trim or split
  progress: Progress | null;
  stream_started_at: number | null;
  user_id: string | null; // Twitch's id of the channel
  starred: boolean; // by the asking viewer
  // admins only: whether anyone starred it (which keeps it from cleanup), and anyone but the asker
  starred_by_anyone?: boolean;
  starred_by_others?: boolean;
  shares?: number; // admins only: how many share links open it or one of its clips
  deleted_at: number | null; // in the trash since
  source_gone_at: number | null; // its YouTube video or its Twitch or Kick VOD is gone since: this is the only copy
  profile_image_url: string | null;
  transcript: boolean;
  live: LiveState | null; // while recording
  transcoded: boolean; // transcoded, or found not to get smaller (or in that codec already)
  transcode: Transcode | null; // what the transcode that replaced its file did
  missing: number; // seconds between start and end the video lacks: gaps that couldn't be filled
  previews: number; // scrub preview sheets, see PREVIEW in _lib/format.ts
  previews_at: number; // when they were made, the sheets' cache key
  thumbnail_at: number; // when its thumbnail was last thrown away to be made again, the thumbnail's cache key
  archived?: boolean; // its file is below the archive folder; unset while there is none
  position: number | null; // where you stopped watching, seconds
  watched_at: number | null; // when you last stopped past 90 % of its video, while your position is there
  category_at?: number; // in a list of one category: where its video gets to that, seconds
  url?: string; // its channel's own address (see Schedule), while that is kept
};

// A stretch the capture missed, in seconds from the start of the recording.
// A missed start (`head`) that wasn't filled lies before the video, at negative times.
// from/to in seconds from the start of the recording; at: where it is in the video, which leaves out unfilled gaps
// `held`: why the stream couldn't be recorded, for a gap of that cause (see LiveState's `held`)
export type Gap = {
  from: number;
  to: number;
  cause: "interrupted" | "ad" | "head" | "offline" | "paused" | "held" | "limit";
  held: string | null;
  filled: boolean;
  at: number;
};

export type HistoryDetail = HistoryEntry & {
  redownloadable: boolean; // its Twitch VOD can replace the file
  cut_pending: boolean; // after a trim or split, its file isn't yet what the rest says
  chapters: Chapter[]; // times in the video, which leaves out unfilled gaps
  titles: Chapter[]; // the stream's titles, the same way, when its channel keeps track of them
  viewers: [number, number][]; // [seconds from the start of the recording, viewers], like the gaps' from and to
  gaps: Gap[];
  summary: Summary | null;
  job: Job | null; // the latest transcript or summary job that isn't done
  damaged: string | null; // what the last integrity check found
};

export type Clip = {
  id: number;
  start: number;
  end: number;
  name: string;
  bytes: number | null;
  outside?: boolean; // set by the watch page: the recording was trimmed or split since and no longer has this range
};

// A recording, or one of its clips, that a share link opens.
export type ShareItem = {
  history_id: number;
  clip_id: number | null;
  title: string | null;
  display_name: string;
  started_at: number;
  status: HistoryStatus; // the recording's: until it is saved, the link shows it live, or not at all if that failed
  trashed: boolean; // left out of the link until it is restored
  clip_name: string | null;
  clip_range: [start: number, end: number] | null; // where the clip is in the recording's video
};

// A share link that still works, as /shares lists it.
export type ShareLink = {
  id: number;
  token: string | null; // what opens it; not known of a link made before it was kept
  note: string;
  password: boolean;
  download: boolean;
  boxes: string[]; // what it shows beside the video (_lib/shares.ts)
  created_at: number;
  expires_at: number | null; // null: never
  opens: number;
  opened_at: number | null;
  items: ShareItem[];
};

// A video of a share link: a recording, or one clip of it (its name is "" when nobody named it). One that is `recording` or
// `processing` plays live, one that `failed` not until it is saved after all.
type SharedVideo = {
  title: string | null;
  channel: string;
  started_at: number;
  length: number | null; // null while it records
  status: HistoryStatus;
  clip: { name: string } | null;
};

// What a share link opens (/play/{token}/info): one of its videos with what is shown beside it, and which others there are.
// `/play/{token}.{id}/…` is about the one with that id.
export type ShareInfo = SharedVideo & {
  item: number;
  items: (SharedVideo & { id: number })[];
  capturing: boolean; // false between two parts of a running recording, while it goes on
  boxes: string[]; // what was chosen to be shown, with or without anything in it yet
  subtitles: boolean;
  download: boolean; // it is allowed, and the video is saved
  expires_at: number | null;
  login: string;
  user_id: string | null;
  services: Service[]; // those its chat and gaps can be from, with what the page shows of them
  stream_secs: number; // how long the stream went on, gaps included, which its viewers and gaps go by
  chat: boolean; // whether it is shared, not whether there is any
  highlights: boolean;
  transcript: boolean;
  clips: Clip[];
} & Pick<HistoryDetail, "chapters" | "titles" | "viewers" | "gaps" | "summary" | "quality" | "resolution" | "previews" | "previews_at" | "stream_started_at">;

// A moment clearly more people than usual wrote in chat at once: the burst is `from`–`to` in the video, `at` (a little
// before it) is where to watch from, `strength` how many times busier than usual chat was.
export type Highlight = { at: number; from: number; to: number; strength: number };

// Chat messages per `bucket` seconds of the video, when Super Chats and stickers were paid for ([at, amount]), and the
// chat's highlights.
export type Heatmap = { bucket: number; counts: number[]; paid: [number, string][]; highlights: Highlight[] };

// A moment of a recording a viewer marked, `at` seconds into the video, with their note (may be empty).
export type Bookmark = { id: number; at: number; note: string };

// A chat message at `at` seconds into the video; `emotes` is Twitch's "id:start-end,…/…" tag. All but Twitch's messages
// have `src` (chatPlatform), Super Chats and the like a `kind`, custom emoji an image per `:name:` in `emoji`, and a YouTube
// member's badge its channel's picture in `badge`.
export type ChatMessage = {
  at: number;
  t: number;
  user: string;
  color: string;
  text: string;
  emotes: string;
  badges: string;
  src?: string;
  slot?: number; // its author's number in the recording, for a name without a color of its own
  kind?: "superchat" | "sticker" | "member" | "gift";
  amount?: string;
  emoji?: Record<string, string>;
  badge?: BadgePicture;
};

export type BadgePicture = { url: string; title: string };

export type Summary = { summary: string; moments: { at: number; text: string }[] }; // at: seconds into the video

// A past stream its service still has (GET /vods), and what the Library knows of it.
export type Vod = {
  login: string;
  display_name: string;
  id: string;
  link: string; // what POST /vods takes
  title: string;
  started_at: number;
  secs: number;
  thumbnail_url: string;
  live: boolean; // its stream is still running
  history_id: number | null; // the recording the Library has of it
  unfinished: boolean; // that recording is still being recorded or downloaded
  approximate: boolean; // started_at is only as near as the service says (a YouTube channel's "3 hours ago")
};

export type JobCounts = { running: number; queued: number };

// emptying the trash: how far it is, or how the last one went
export type Emptying = { running: boolean; run: number; done: number; total: number; failed: number; error: string | null };

// removing a channel: how far moving its recordings to the trash is, or why some couldn't be moved
export type Removing = Omit<Emptying, "run">;

// a channel with recordings but no schedule (GET /unscheduled)
export type Unscheduled = Pick<Schedule, "login" | "display_name" | "profile_image_url" | "recordings" | "bytes" | "seconds" | "video_seconds" | "twins"> & {
  removing: Removing | null;
};

export type CutKind = "trim_start" | "trim_end" | "split";

export type Job = {
  id: number;
  kind:
    | "transcribe" | "summarize" | "previews" | "transcode" | "transcode_now" | "verify" | "redownload" | "subtitles" | "chat" | "archive" | "relayout" | "vod"
    | CutKind;
  history_id: number;
  title: string | null;
  display_name: string;
  state: "queued" | "running" | "done" | "failed";
  progress: number;
  total: number | null;
  attempts: number;
  error: string | null;
  cost_usd: number;
  not_before: number;
  updated_at: number;
  // a running transcode: speed in times real time, the new file so far and its size at this rate
  encoding: { percent: number; speed: number; left_secs: number | null; bytes: number; final_bytes: number | null } | null;
  percent: number | null; // a running move to the archive or the current folders, VOD download, trim or split
  bytes_per_sec: number | null; // how fast such a move copies to another disk
  // the queue it waits in: local work (CPU), online work, video files (one at a time), downloads
  queue: "local" | "online" | "files" | "downloads";
};

// What moving the saved recordings to the current folders would do (`/storage/relayout`).
export type RelayoutPreview = {
  moving: number;
  bytes: number;
  copying: number; // of those, the ones going to another disk
  staying: number; // in place already
  folders: { path: string; count: number }[]; // where they go, the most first
  left_out: { why: "recording" | "trash" | "archive" | "busy" | "missing" | "service" | "root"; count: number }[];
};

export type TranscriptLine = { start_ms: number; end_ms: number; text: string };

// A transcript match; the matching words in `snippet` are wrapped in [[ ]].
export type Hit = { history_id: number; title: string | null; display_name: string; start_ms: number; snippet: string };

// A recording whose chat has what was searched for: its first such message, `at` seconds into the video, with the words
// found in `snippet` wrapped in [[ ]], and how many more of them it has (99 at most).
export type ChatHit = { history_id: number; title: string | null; display_name: string; at: number; user: string; snippet: string; more: number };

// A named point in a recording that a search found: a clip (`at` its start in seconds, `text` its name) or one of the
// asker's bookmarks (`at` the moment, `text` its note).
export type Moment = {
  history_id: number;
  at: number;
  text: string;
  login: string;
  display_name: string;
  title: string | null;
  started_at: number;
} & ({ kind: "clip"; clip_id: number } | { kind: "bookmark"; bookmark_id: number });

// A moment as the page of clips and bookmarks lists it, named or not: with a clip's `end`, its recording's video
// `length` in seconds (null while it records), and what the picture of its recording goes by.
export type MomentCard = Moment & { end: number | null; length: number | null } & Pick<HistoryEntry, "status" | "ended_at" | "previews" | "previews_at" | "thumbnail_at">;

// Recordings added up: how many, their videos' length, their size, and how many of them you have watched.
type Sum = { recordings: number; seconds: number; bytes: number; watched: number };

// The Library in numbers: the saved recordings that aren't in the trash, by when they were recorded.
export type Stats = Sum & {
  missing: number; // seconds of stream the videos lack and should have: lost, covered by ads or missed at the start
  causes: Partial<Record<Gap["cause"], number>>; // `missing` by cause
  filled: number; // seconds of such gaps that were filled in afterwards
  by: "day" | "month"; // what `periods` are
  periods: (Sum & { key: string })[]; // "2026-11-08" or "2026-11", every one from the first to today
  channels: (Sum & { login: string; display_name: string; profile_image_url: string | null })[]; // the most recorded first
  categories: [name: string, seconds: number][]; // the ten with the most recorded time
  hours: number[]; // the seconds recordings ran in each hour of the week, the server's local time: 168, Monday 0:00 first
  transcoded: number; // recordings a transcode replaced
  saved_bytes: number; // what that saved
  archived: Sum | null; // what is in the archive folder; null while none is set
};

export type AiSettings = {
  engine: "off" | "local" | "cloud";
  whisper_model: string;
  whisper_models: string[];
  whisper_available: boolean; // whisper-cli is installed on the server
  base_url: string;
  api_key_set: boolean;
  transcribe_model: string;
  chat_model: string; // for summaries; empty: none
  budget_usd: number | null;
  auto: boolean;
  spent_this_month: number;
};

export type Activity = {
  id: number;
  at: number;
  kind: string;
  login: string | null;
  history_id: number | null;
  text: string;
};

// How the asking person arranged the Now page (_lib/now-layout.ts puts it in order); both empty until they did.
export type NowLayout = { order: string[]; hidden: string[] };

// What was picked under Settings › Appearance beside that; what isn't there is as in _lib/appearance.ts's DEFAULTS.
export type Appearance = {
  theme?: "system" | "light" | "dark";
  accent?: string;
  language?: "auto" | "en" | "de";
  length?: "stream" | "recorded";
  volume_boost?: boolean;
  player_keys?: boolean;
};
// `person`: an id of who it is kept for, null after the viewer password; `settings`: null until they picked something
export type KeptAppearance = { person: string | null; settings: Appearance | null };

// `name`: who logged in through single sign-on or a proxy's header; null after a password
// A device linked with a code on /link (a TV's media player app): who linked it, when, and when it was last used.
export type Device = { id: number; name: string; role: "admin" | "viewer"; user: string | null; created_at: number | null; last_used: number | null };

export type Me = {
  role: "admin" | "viewer" | null;
  protected: boolean;
  viewer_password_set: boolean;
  oidc: string | null;
  name: string | null;
  old_image: boolean; // for an admin: the Docker image still comes from its old address
};

export type Oidc = {
  issuer: string;
  client_id: string;
  client_secret?: string;
  client_secret_set?: boolean;
  name: string;
  groups_claim: string;
  admin_group: string;
  viewer_group: string;
};

// One per disk: the download path's first, then those of other root folders and of the archive folder that are on
// yet another one. Each has the folders on it and counts the recordings stored there.
export type Disk = {
  kind: "download" | "archive";
  folders: string[];
  recordings: number;
  trash: number;
  free: number | null;
  total: number | null;
  days_left: number | null;
};
export type Storage = { disks: Disk[] };

export type StorageSettings = {
  transcode_codec: "" | "av1" | "hevc";
  transcode_encoder: string; // "": the first that works
  transcode_args: string; // the picked encoder's quality arguments; "": its own
  transcode_when: "night" | "after";
  transcode_hours: [number, number]; // local, from included, to not; may wrap midnight
  transcode_same: boolean; // also re-encode videos already in the codec
  transcode_auto: boolean; // every recording without being asked, unless a channel's or service's rules say otherwise
  archive_path: string;
  archive_after_days: number; // 0: never
  previews_path: string; // "": next to each video
  previews_hq: boolean; // thumbnails 1280 wide instead of 320, sheet frames 320×180 instead of 160×90
  chat_search: boolean; // the saved chats are kept in an index, which Ctrl+K searches
  // how far that index is: its messages and size, and how many of the saved recordings are in it; null: unreadable
  chat_index: { messages: number; bytes: number; indexed: number; total: number } | null;
  encoders: Record<"av1" | "hevc", string[]>; // what this server's ffmpeg has, in the order they're tried
  encoder_args: Record<string, string>; // each encoder's own quality arguments
};

// A channel's cleanup rules (null: off) and how many recordings they'd let go tonight.
export type Policy = { keep_days: number | null; keep_last: number | null; max_gb: number | null; watched_days: number | null };
// a channel's cleanup rules, its service's defaults, and how many recordings they let go tonight
export type Retention = Policy & { defaults: Policy; expired_now: number };
// a recording that goes to the trash tonight: the rule that lets it go, that rule's number, and whether its file isn't
// there, which keeps it until its drive is back
export type CleanupEntry = HistoryEntry & { why: keyof Policy; limit: number; away: boolean };

export type ChannelResult = {
  broadcaster_login: string;
  display_name: string;
  is_live: boolean;
  thumbnail_url: string;
  game_name: string;
  title: string;
  video_id?: string | null; // a pasted YouTube video link: the video
  starts_at?: number | null; // … and its start when it is scheduled
  past?: boolean; // … or that it was a live stream that has ended, which can be downloaded
};

export type Tool = "streamlink" | "yt-dlp";

// What Streamlink and yt-dlp say about another site's address (POST /sites/probe).
export type SiteProbe = {
  streamlink: boolean;
  ytdlp: boolean;
  live: boolean;
  finished: boolean;
  name: string;
  title: string | null;
  url: string; // the address as it is stored
  key?: string; // the channel the address already is, while it has a schedule
};

export type Live = {
  login: string;
  live: boolean | null; // null: another site the polls haven't heard of lately
  stream: { title: string; game_name: string; viewer_count: number; started_at: string } | null;
  user: { display_name: string; profile_image_url: string; url?: string }; // url: the page its extension names
  left_out?: "category" | "title" | "hours" | "day" | null; // which rule, or its plan, keeps the stream from being recorded
};

// What an action reports: a message, optionally with a way to take it back.
export type Message = string | { text: string; undo: () => Promise<unknown> };
// Runs a user action: shows the returned text or the error, then refreshes the lists.
export type Act = (fn: () => Promise<Message | void>) => Promise<boolean>;

const UNREACHABLE = "Can't reach the server. Try again in a moment.";

// What the server refused, with its message; a request that didn't get there is a plain error.
export class ApiError extends Error {
  status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

// `body` goes as JSON, a file (Blob) as it is. Aborting `signal` also ends the server's work on it.
export async function api<T = void>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  const file = body instanceof Blob ? body : null;
  const res = await fetch(`/api${path}`, {
    method,
    signal,
    headers: body ? { "Content-Type": file ? file.type : "application/json" } : undefined,
    body: file ?? (body ? JSON.stringify(body) : undefined),
  }).catch((e: Error) => {
    // each browser has its own words for a server that isn't there; an ended request is no such failure
    throw signal?.aborted ? e : new Error(UNREACHABLE);
  });
  // a password is set and this browser isn't logged in (or the session ran out); a share link's page asks only /play/,
  // which Tapedeck never answers so, and a proxy's own login there means the link isn't let through: dead to its holder
  if (res.status === 401 && location.pathname !== "/login" && location.pathname !== "/share") {
    // a full load drops every page's state and the event stream
    location.href = `/login?next=${encodeURIComponent(location.pathname + location.search)}`;
  }
  if (!res.ok) {
    // a proxy's own error page, while Tapedeck restarts behind it say
    const why = res.headers.get("content-type")?.startsWith("text/html") ? "" : await res.text();
    throw new ApiError(why || (res.status >= 502 && res.status <= 504 ? UNREACHABLE : `${res.status} ${res.statusText}`), res.status);
  }
  // an answer without a body (204, or 202 for work that goes on) is no value
  const text = await res.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

// No more notifications to this browser. Either half is enough for that, so neither waits for the other, and only both
// failing is a failure.
export const endPush = () =>
  pushTurn(async () => {
    const device = await pushSubscription();
    if (!device) return;
    const [browser, server] = await Promise.allSettled([
      device.unsubscribe(),
      api("/push/subscription", "DELETE", { endpoint: device.endpoint }),
    ]);
    if (browser.status === "rejected" && server.status === "rejected") throw server.reason;
  });

// What this browser gets notifications about; null: none. One the server doesn't know (signed out everywhere, a changed
// password, someone else's login before this one) is ended in the browser too, or it would go on showing what is sent
// for that other login. Only the server's own answer does this, not a proxy's 404 while the server restarts.
export const pushState = () =>
  pushTurn(async () => {
    const device = await pushSubscription();
    if (!device) return null;
    const { endpoint } = device;
    try {
      return { endpoint, ...(await api<{ events: NotifyTarget["events"] }>("/push/state", "POST", { endpoint })) };
    } catch (e) {
      if (!(e instanceof ApiError) || e.status !== 404 || e.message !== "This device gets no notifications") throw e;
      // should that fail, the next check tries again
      await device.unsubscribe().catch(() => {});
      return null;
    }
  });

export type FolderListing = {
  path: string;
  parent: string | null;
  folders: { name: string; path: string }[];
};
