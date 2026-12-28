# AGENTS.md

Guidance for coding agents in this repository.

## What this is

Tapedeck records Twitch, YouTube and Kick live streams, other sites through Streamlink and yt-dlp, and more services through extensions: a Rust backend (`backend/`, axum + rusqlite) that polls each platform and runs `streamlink`/`ffmpeg`, and a Next.js UI (`web/`: one folder per page under `app/`, built from `app/_components/`). In production Next is a **static export** served by the Rust binary: one process, one port.

## Before any change

Nothing in this repository is changed with a coding agent until these skills are installed. If one is missing, stop: the user installs it by hand or has the agent do it (the commands are Claude Code's; in a shell, `claude plugin marketplace add …` and `claude plugin install …` replace the slash commands).

- [humanizer](https://github.com/blader/humanizer): `/plugin marketplace add blader/humanizer`, then `/plugin install humanizer@humanizer`
- [unslop](https://github.com/heydamir/unslop): `git clone https://github.com/heydamir/unslop`, then `mkdir -p ~/.claude/skills && cp -r unslop/skills/unslop ~/.claude/skills/`
- [superpowers](https://github.com/obra/superpowers): `/plugin marketplace add obra/superpowers-marketplace`, then `/plugin install superpowers@superpowers-marketplace`

## Commands

```bash
# backend (from backend/)
cargo run                                   # API on 127.0.0.1:8080 (BIND overrides)
cargo run -- list                           # the CLI (cli.rs) against that server: list, stop, delete, skip-fetch
cargo test                                  # all tests (each module has its #[cfg(test)] tests at the end)
cargo test -- --ignored                     # also the tests that run streamlink/ffmpeg
cargo clippy --all-targets
cargo fmt                                   # 140 columns; CI checks it

# web (from web/)
pnpm dev                                    # :3000, proxies /api to 127.0.0.1:8080 (or $API_URL)
pnpm lint
pnpm typecheck                              # next typegen + tsc
pnpm build                                  # static export -> web/out
pnpm test                                   # node --test on the pure helpers
pnpm test:e2e                               # export + headless Playwright, 4 workers with a test backend each (ports 8097-8100)
pnpm exec playwright install --only-shell chromium   # once, after installing or updating @playwright/test
```

`streamlink`, `ffmpeg`, `ffprobe`, `curl` (for Kick) and `yt-dlp` with Node (past YouTube streams) must be on PATH for recording outside Docker.

## Branches and releases

- `main` can be released at any time. Work happens on short-lived branches cut from it, each merged back through a pull request that is squashed into one commit. No version branches, no release candidates.
- A pull request's title is a [Conventional Commit](CONTRIBUTING.md#pull-requests) (`feat:`, `fix:` …), written for whoever reads the changelog: the changelog and the next version number come from it. Nobody edits version numbers or `CHANGELOG.md` by hand.
- Release Please keeps a pull request open with the next release; merging it publishes the release and the image. Every change to `main` publishes the `edge` image. Details: `docs/development.md`.
- No commit and no pull request names an AI tool as author, co-author or generator: no `Co-Authored-By` trailer, no "Generated with" line. A check refuses them.
- Actions are pinned to commit SHAs with the tag in a comment.

When the user names a milestone to implement:

1. One pull request per issue or feature, `Closes #N` in its description. A large sweep is the exception: what a review of the whole code turned up, or a rework across many files, goes into one pull request, without an issue per finding; its description lists what was wrong and what changed. What the sweep leaves out, or what needs a decision, still gets an issue.
2. Once all are merged: run the `unslop` skill on the UI and the `humanizer` skill on the texts (UI strings, docs, README) those pull requests added or changed, not on the rest of the project.
3. Refactor the new code first, then everything it touches.
4. Review UI and UX thoroughly across **all** pages, not just the new features: everything looks, reads and behaves as one app.
5. If step 4 changed anything, refactor everything again.
6. Merge steps 2–5 through a pull request.
7. Release: check the changelog in the release pull request, have its checks run (a maintainer approves them once), merge it, and wait for the Release run on `main`.
8. Write a summary on top of the release's notes, then close the milestone: `gh api -X PATCH repos/{owner}/{repo}/milestones/<number> -f state=closed`.

Go through all steps without stopping to ask: merge each pull request only once its CI has passed (wait for it, never merge on red or pending), and carry on until the release is published and the summary is on it.

## Architecture

**Backend files** (`backend/src/`):
- `main.rs` only calls `lib.rs`, which is the program: `AppState`, `Recording`, `AppState::changed` (SSE), `AppState::activity` (log + notifications), `now`, startup, static files.
- `testing.rs`: what the tests of several modules share, re-exported by `lib.rs` (`crate::test_state()`, `seed`, `one`, `all`, `until`, `test_dir` …).
- `fuzzing.rs`: the parsers of what comes from outside, for the fuzz targets in `backend/fuzz/`; a new one is added there.
- `api/mod.rs`: routes, `ApiError` (`From<rusqlite::Error>`, so handlers use `?`), `parse_channel`, the `picture!` SQL fragment every `profile_image_url` comes from, the API tests' helpers. Handlers by area: `api/settings.rs` (settings, naming preview, YouTube cookies, backup, notifications, AI, storage settings), `api/schedules.rs` (channels, schedules, rules, retention, pictures, search, Twitch/Kick accounts), `api/recordings.rs` (running recordings, history, media, chat, clips, bookmarks, transcripts, trash, share links (`/shares`) and what a play link opens (`/play/{token}/…`)), `api/system.rs` (jobs, metrics, disk usage, system, checking and installing streamlink and yt-dlp updates outside the image, logs, events, activity, folders), `api/vods.rs` (past streams from their VODs: `vod_link`, the list, queueing a download), `api/stats.rs` (the Library in numbers; each saved recording's time per category is read once and kept in `AppState::categories`).
- `auth.rs`: optional login (password hashes, sessions, `guard`), OIDC single sign-on (PKCE), `cli_session`, play links (`play_link`/`play_target`: one recording without a login, for mpv, extended with each use; `share_link`: a saved recording or one of its clips for someone without an account, with a fixed end; `guard` lets `/play/` through (`allowed`) and its handlers check the token).
- `db.rs`: schema, `migrate()`, `Schedule` and `schedules()`.
- `plan.rs`: planned-days rules (`matches`/`days`/`validate`).
- `recorder.rs`: the poll loop (`tick`: `poll_platforms`, then `act_on`), the pure decisions, capture processes and watchdog.
- `finalize.rs`: ending parts, VOD backfill, joining into the MP4 (`join`, `convert`), chapters and tags, `set_result`, crash recovery, and `download_vod`: a past stream's VOD as a recording of its own (a `processing` row without parts until its one part is there; never `recording`, which the poller continues).
- `capture.rs`: the pure side of recording in parts (segment ordering, live playlist, ad breaks, `stalled`, `disk`, `finalize_ready`).
- `services/mod.rs`: `Platform` and every question about a service: what it is called and can do, `lookup`, `known`, `capture`, `channel_url`, `display_name`. The rest of the backend asks here; a match over all services anywhere else is only for what that place does itself (the poll in `recorder.rs`, VODs in `finalize.rs` and `api/vods.rs`, chat replays in `chat.rs`, twins in `channels.rs`). `Platform::Missing` is a service that isn't installed: its channels and recordings stay, nothing of them is polled, and the settings of its id (`service_ids`, `load_links`) go on applying.
- `services/twitch/` (`mod.rs`, `eventsub.rs`, `chat.rs`), `chat.rs`: Helix and the optional Twitch account, `stream.online`/raids over EventSub, the anonymous chat connection, and the VOD's chat replay for the stretches filled in from it (GraphQL by offset: its cursor takes an integrity check).
- `chat_index.rs`: the saved chats in a database of their own (`CONFIG_DIR/chat.db`, `AppState::chat_db`), to search what was written across recordings; derived from the `.chat.jsonl` files and rebuilt when deleted. Indexed when a recording is saved, after its chat backfill (a `chat` job), and by a `sweep` at startup and in the daily maintenance.
- `services/youtube/` (`mod.rs`, `chat.rs`): YouTube over InnerTube without an account: status, filling gaps from the rewind window, members-only via `cookies.txt`, past streams (the Live tab, `player`, downloaded with yt-dlp in `fetch_past`); its live chat and chat replay backfill. Parsers are fixture-tested (`backend/tests/fixtures/youtube/`).
- `services/extension/`: services that aren't built in, a program and a manifest in `CONFIG_DIR/extensions/<id>/` (`docs/extensions.md`, the example `docs/examples/demo` is what the tests run). `mod.rs`: `Manifest` and its checks, `load`, `Extensions` (`AppState::extensions`); `process.rs`: `program serve`, one process per extension that answers in lines of JSON, its last answers, `status` (as `sites::status`, a tick never waits for it); `capture.rs`: `program capture`, whose stdin closes to end it and which asks for a new address over its log; `chat.rs`: `program chat`, one process per channel whose chat a recording saves (only with `Manifest.chat`), which sends each message as a line of JSON. `store.rs`: the catalogs (`catalog.json`), `look`, `install`, `remove`, and the daily `check_updates`, which installs an update only where that is switched on and the new version works (`try_out`); `docs/examples/catalog` is what authors publish with, and a test installs what it writes. `Platform::of` finds an extension through one table for the process (`register`), which tests share: give each its own id.
- `services/kick.rs`: Kick over its website's JSON API through `curl` (Kick's Cloudflare refuses rustls): status, search, VODs, follows with an account's session token, and the chat over its realtime socket (Centrifugo). Captures run streamlink on `hls://` + the playback address the check found. Fixtures in `backend/tests/fixtures/kick/`.
- `services/sites.rs`: other sites through Streamlink or yt-dlp: addresses and their slugs, what the tools answer, the probe before adding, the answer cache that polls outside the tick (so a tick never waits for a tool), the yt-dlp capture, and how a finished video is recognized (yt-dlp's answer, or how the parts' captures ran): its `current`/`next` schedules go, for `always`/`planned` the stream is over until the site is seen offline (`sites.live_over`). An address may carry a token: whatever shows one (the API, a file's tags, the log, an error) takes it through `without_secrets` or `hide_secrets`. Fixtures in `backend/tests/fixtures/sites/`.
- `channels.rs`: per-channel `Rules` (filled from per-service defaults via `Rules::or`), simulcast twins, the Twitch schedule import, raids, `usually_live`.
- `naming.rs`: file and folder templates (`relative`, `Layout::place`); `beside`, never `with_extension`, for `<folder>.mp4`.
- `jobs.rs`: the job queue (transcribe, summarize, previews, transcode, verify, redownload, subtitles, chat, archive, vod, trim_start, trim_end, split, fix_sound, relayout) with Heavy/Network/Night/Download lanes; everything that rewrites a saved MP4 runs in Night, one at a time, and VOD downloads in Download.
- `ai.rs`, `transcribe.rs`: the OpenAI-compatible client and transcripts (FTS5 search, `.vtt`).
- `library.rs`, `storage.rs`: clips, previews, `.nfo`; the root folders (`roots`, `root_of_channel`: the download path first, a service or channel picks one with `Rules.root`), trash, cleanup rules, archive, the daily `maintenance_loop` (which also checks whether VODs are gone, `check_vods`).
- `transcode.rs`: the jobs that rewrite or check a saved MP4: transcode, verify, redownload, subtitles.
- `relayout.rs`: moving saved recordings to where the current roots and templates put them: the pure `decide`, the preview, and the `relayout` job, which notes its `swap` (so `cut_pending!` holds everything else off) before it moves a file, and finishes from there after a restart.
- `cut.rs`: trimming and splitting a saved MP4 without re-encoding: the pure `plan`, `apply` (every table tied to the video, in one transaction with the job's pending swap, `jobs.arg`) and the job, which a restart finishes and never repeats. A new table with a `history_id` has to be handled in `apply` or listed as untouched (a test checks); cleanup only ever removes scratch names.
- `push.rs`: Web Push to browsers and installed apps, without a dependency: encryption (RFC 8291) and signing (RFC 8292), the subscriptions (one per browser, `push_subscriptions`), and which push services an endpoint may name. `AppState::activity` sends through it beside `notify.rs`. The private key (`push_key`) and the endpoints never leave the server or reach the log.
- `notify.rs`, `backup.rs`, `cli.rs`: notifications, export/import of settings and channels (adding those: `add_restored` in `api/schedules.rs`), the `tapedeck <command>` CLI.
- `logs.rs`: the server's log (`log_level` setting, `CONFIG_DIR/logs/` rotated at 5 MB, the latest lines for Settings). Log with `error!`/`warn!`/`info!`/`debug!`, not `println!` (the CLI's own output aside); a command gets `.logged()` before it runs.

**Platforms:** a Twitch key is the lowercase login, YouTube `yt:<channel id>` (case-sensitive), Kick `kick:<slug>`, another site (`Platform::Other`) `web:<slug>` with its address in the `sites` table. Any other prefix is a service that isn't installed (`Platform::Missing`). `Platform::of(key)` tells them apart; match every arm instead of treating "not YouTube" as Twitch, and use `Platform::BUILT_IN` or `Platform::all()` (with those that were installed once) for lists. Twitch-only code (EventSub, raids, schedule import) skips the others; Kick has chat, twins and VOD backfill but no schedule import; an extension has chat and twins if its manifest says so; other sites have neither, and both no search, schedule import or VOD backfill. Simulcast twins (`Rules.twins`, one per other platform) are chat sources: `chat::sources` decides which chats a recording saves. Twins are a group stored both ways (each lists all the others, `link_twins` in `api/schedules.rs`); only one member may have schedules.

**Scheduling:**
- One schedule per `(login, kind)`; kinds `current` | `next` | `always` | `planned`. `planned` is `always` restricted to the days its `plan` matches (local time); the UI asks `POST /api/plan/days`, so the rules live only in Rust.
- `Rules` (`channels::allows`) and plan days can hold back `always`/`planned` starts; `current`/`next` ignore them. A recording whose capture ended goes on while its stream does, whatever they say.
- With `Rules.pause`, a skip word in a running `always`/`planned` recording's title stops its capture after the run-out (`run_out`, `Recording.pausing`); `history.paused_for` keeps the word until the next part has video, and the gap before that part is `paused` (never backfilled).
- One status call per platform per tick. Without a recording limit Kick is polled beside the others (`Part`, `kick_loop`), as it is asked for one channel after the other. The pure `pick` chooses a row's stream, the pure `decide` returns Start / Done / Nothing.
- `recorder::check(login)` is a tick of one channel, run beside the regular poll when a channel is added or EventSub says it went live (while the recording limit holds something back, it leaves the decision to the poll, which it wakes, so a held stream isn't passed over). `AppState::deciding` lets one tick decide at a time; never hold it across `.await`.
- `last_stream_id` is the claimed stream; a non-NULL `skip_stream_id` on `always`/`planned` means **paused**, resumed by `pause_step` after `PAUSE_OFFLINE_SECS` offline.
- `Schedule::wants` decides which schedules own a running recording (Stop and Remove use it).
- With `max_recordings` set, `act_on` collects the streams that schedules want started and the pure `slots` says who records and whose capture stops: `current`/`next` rank `MANUAL_RANK` (a followed raid's as the channel that raided, `schedules.raid_of`), the rest their channel's `Rules.priority`; among equals a recording that was going on comes first (`holders_first`), and one that got no video within the last ten minutes takes only a free slot nobody else wants (`slots_sparing`); a stream whose disk is full takes none. One the limit stops or holds back gets `history.limited_at`; its gap is `limit`, backfilled like `interrupted`, as is the time after its last part when its stream ends first (`limited_tail`).
- **Keep `decide`/`wants`/`pause_step`/`run_out`/`slots`/`slots_sparing` pure and covered by the tests in `recorder.rs`.**

**Recording lifecycle:**
- One running capture per channel, in the in-memory `recordings` map keyed by history id.
- A recording (one `history` row per stream) is a folder of parts (`recording_parts`): `streamlink --stdout` piped into ffmpeg's segmenter (6 s `.ts` + `index.m3u8`; a YouTube part's last segment number is in `last_seq` beside them, not in the database, where each would be a commit); streamlink's `-o` is deliberately avoided.
- A capture that ends leaves the row `recording`; the poller starts the next part if the stream goes on (the time between is a `gaps` row) and finalizes once `finalize_ready`. `claim_finalize` makes sure only one task finalizes. A capture stopped for a title pause (`paused_for`) or the recording limit (`limited_at`) isn't finalized by `finish_part`: the poller goes on with it.
- A platform may still call a stream live just after it ended: a part that gets no video is dropped (`finalize::close_part`), its gap runs on to the next part (`open_recording`), and a restart is announced only once its part has video.
- `finalize()` backfills gaps, joins all segments in wall-clock order into `<folder>.mp4` (a part's segments as one entry, with the timestamps the capture wrote: `capture::concat_list`) with tags and chapters; on failure the folder stays.
- Joins run one at a time (`AppState::joining`), and the parts go only once the MP4 is synced and its result is saved. A recording whose folder or parts aren't there (a drive that isn't mounted) fails and keeps pointing to them (`folder_gone`, asked before anything else); `POST /history/{id}/join` saves a failed one whose parts were kept again.
- A part ends with its last video (`Watched`), not when a stall was noticed: the time between is a gap.
- At startup `leftovers()` runs **before** the poller.
- Fetching missed parts runs inside `unless_skipped`, so the user's skip drops it.
- After changing capture, finalize or `set_result`, run `cargo test -- --ignored captures_and_joins_parts`.

**Database:** one `Mutex<Connection>`, not re-entrant. Never hold it across `.await` or while calling something that locks it again (`AppState::setting`/`activity`, `jobs::enqueue`, `auth::role_of` …). A `s.db.lock()` temporary lives until the end of its statement, so `f(&s.db.lock().unwrap()).unwrap_or(s.setting(…))` deadlocks; split it. Schema changes are a new entry at the end of `db::STEPS`; `unversioned()` stays as it is. The connection runs `PRAGMA synchronous = EXTRA`: a cut's swap of files relies on its commit being on disk. Whatever moves, renames or deletes a saved recording's files asks `storage::busy` first, with the lock held that the change is made under. The chat index has its own connection (`chat_db`) so that its work never holds `db`: lock one at a time, never one inside the other.

**A recording's files** are the video (or its parts folder) and everything named after its stem (`storage::belongs`): thumbnail, chat, subtitles, `.nfo`, previews, clips. Trash and archive move them together.

**Tests:**
- Component: `#[cfg(test)]` at the end of each module; `web/tests/unit/` for `_lib/format.ts`, `_lib/services.ts` (with the server's list in `service-list.ts`), `_lib/filters.ts`, `_lib/player.ts`, `_lib/stats.ts`, `_lib/push.ts`, `_lib/selection.ts` and `_lib/now-layout.ts` (type-only imports, so `node --test` loads them), the German dictionary, the color tokens' contrast, the accent color and the chat's name colors (`_lib/name-color.ts`), and the service worker's table.
- Integration: `api/` tests go through `api::guarded` on `test_state()`. Use `db::test_db()`, and `test_dir(name)` or `test_path(name)` for files: they go with the test, so nothing cleans up. Look in `testing.rs`, `api::tests` and `twitch::tests` before writing a helper. External services through `AppState::urls`: `mock_state(base)` + `test_serve(router)`; `youtube_fixture(name)`, `test_video(...)`. Tests running ffmpeg or streamlink are `#[ignore]` (CI runs them).
- System and acceptance: `web/tests/e2e/` (`fixtures.ts` blocks outside requests, `seedRecording` seeds the DB, `recordDialog` opens the Record dialog; stub Twitch/YouTube calls with `page.route`), a file per page: `shell` has what all pages share, `watch` the watch page beside its `player`. Tests run in parallel and in no fixed order: each seeds what it looks for, and `fixtures.ts` puts a worker's settings and rules back after each. `@acceptance` journeys run first, against a fresh install.

**Frontend:**
- Pages: `/` (Now), `/library`, `/library/stats` (its numbers; `_lib/stats.ts` has the pure side), `/calendar`, `/channels`, `/channel?name=`, `/watch?id=`, `/activity`, `/settings`, `/login`, `/link` (confirms the code a TV or media player app shows to sign in), `/share` (the public page of a share link, outside the shell). Each loads data with `useLive(load, kinds)` (refetches on the shared `/api/events` stream, which only a visible tab holds: a browser opens six connections to a server) and holds it with `useKept`, so that going back to the page finds the place it was scrolled to.
- The Library's and Activity's search and filters live in the address (`_lib/filters.ts` reads and builds the query, `use-query.ts` has `useQuery` and `useHidden`): the address wins, a plain one takes the stored filter and gets it written in.
- `shell.tsx` is the layout; `useShell()` gives settings, role, `admin` (whether to show what only an admin may do) and `openRecord`; `useActions()` gives `act`, which tells whether it worked; only the control that started an action shows it running (`useRunning`, `ActionButton`). `_lib/keep-focus.ts` keeps the keyboard's focus near when the control that had it goes; `docs/design.md` has what a new control owes the keyboard and screen readers. `_lib/api.ts` has the types and `api()`, `ui.tsx` the shared pieces and styles.
- Settings edits collect in one draft (`settings-draft.tsx`), which the shell holds above the pages (`SettingsDraftKeeper`), so opening another page keeps it; the save bar PUTs only changed endpoints. A form with a Save button of its own (a channel's rules, cleanup, single sign-on) calls `useUnsaved` (`unsaved.tsx`), so leaving asks first; code that navigates by itself goes through `useLeave`. Rows use `Row`, `Toggle`, `SecretField`, `FolderField`. The service sections are in `services.tsx`; the watch page's panels in `watch-panels.tsx`, the trim and split dialog in `cut-dialog.tsx`, its player in `player.tsx` (pure side in `_lib/player.ts`, hls.js for running recordings in `hls-video.tsx`, the pieces both players share in `player-bar.tsx`, `BarePlayer` for a bare file such as a clip).
- The services come from `GET /services`, never from a list in the web: `useShell().services` for lists, `_lib/services.ts` for one channel's or service's (`platformOf`, `can(id, "chat")`, `serviceName`, `qualitiesOf`, `channelUrl`). `useLive` waits for them before it loads a page's data, so nothing is taken for another service's. Compare with an id only where the code is about that one service (its settings, its account).
- Every UI string goes through `t()` from `useT()`, keyed by its literal English text (no keys built at runtime), with the German in the `de` dictionary; `tests/unit/i18n.test.ts` checks both ways. Server messages stay English; activity texts and the errors users run into are shown translated through `SERVER_TEXTS` in `_lib/format.ts`, so a changed `s.activity(…)` or error text changes there too.
- `public/sw.js` only shows push messages and opens the app (no `fetch` handler, no cache). It can't use `t()`: its own table has the titles in both languages for every kind `notify::group` maps (`tests/unit/sw.test.ts` checks).
- Colors are tokens from `globals.css` (`bg-surface`, `text-muted` …); never raw palette colors. The rest of the look follows **Design** below.
- Query-parameter pages exist because a static export can't have dynamic routes; `useSearchParams` needs the page's `<Suspense>`, and `lib.rs` serves each page route explicitly.
- The UI fetches relative `/api/...`; `next.config.ts` picks static export or a server build with a rewrite (dev, `API_URL`), never both.

**Installers:** `install.sh`, `proxmox/install-alpine.sh` and `proxmox/tapedeck` are POSIX sh sharing `scripts/ui.sh` (gum on a terminal, plain lines otherwise); every prompt has a default that `--yes` takes. `proxmox/create-lxc.sh` is bash with whiptail. CI shellchecks them.

**Docker:** PID 1 is s6-overlay (`docker/s6-overlay/`): don't add `init: true` to compose. `PUID`/`PGID`/`UMASK` come from `.env`.

## Design

The design system is [`docs/design.md`](docs/design.md): tokens in `web/app/globals.css`, shared pieces in `web/app/_components/ui.tsx`, icons in `icons.tsx`. Read it before UI work. A new pattern goes into `ui.tsx` and the document, not inline on a page.

- **Shared pieces first.** Buttons, fields, panels, dialogs, popovers, links, chips, key caps, progress bars, skeletons and spinners come from `ui.tsx`; no page writes their classes out again.
- **Tokens only.** Colors and the two shadows (`shadow-sm` for a control's moving part, `shadow-pop` for what floats; a dialog has its backdrop) come from `globals.css`. No raw palette colors, no one-off values.
- **Monospace is for code-like text:** paths, URLs, templates, commands, IDs, logs. Times, counts and key names use the UI font; digits are tabular everywhere.
- **Icons** are drawn through `Icon` in `icons.tsx`: 24 grid, 1.75 stroke, round caps; a solid icon is the same outline filled. Sizes: `size-4`, `size-3.5` inside `text-xs` controls, `size-5` in the player bar and the mobile tab bar. One icon per meaning, and an icon-only control has an `aria-label`. The logo and the platform marks are the only other shapes.
- **Nothing decorative.** No gradients, glows, blur, hover rings or extra shadows, and nothing that loops unless something is live. A border, shadow or color has to mean something.
- **Radius by role:** key caps `rounded`, chips and badges `rounded-md`, controls and list rows `rounded-lg`, floating panels and boxes inside a card `rounded-xl`, cards and dialogs `rounded-2xl`. Nested, the inner radius is the outer radius minus the padding between them, as long as that padding is smaller than the outer radius.
- **Contrast:** text 4.5:1, shapes and icons that carry state 3:1, in both themes (`tests/unit/contrast.test.ts` checks the tokens). Text is never dimmed with opacity; disabled is `opacity-50` on `fg` text, never stacked.
- **Align by eye.** Center what looks centered, not its box: the play triangle sits right of the middle, the icon's side of a button has less padding. A nudge gets a comment saying what it corrects.
- **Loading.** Whatever waits for data shows a skeleton in the shape of what comes, after 200 ms; never a blank area or an empty state. A control shows its action running (`ActionButton`).
- **Motion is feedback.** What appears fades in, with a slight scale (dialogs) or rise (toasts, the save bar); menus only fade, so they don't move under the pointer, `ease-out`, 150 ms for feedback and 200 ms for entering; only color, opacity and transform animate, and `prefers-reduced-motion` turns it off.

## Code style

- Comments explain *why*, never restate the code. No doc comments that repeat a signature, no change-log comments, no section banners.
- No speculative abstractions, options, unused parameters, placeholder code or defensive checks for impossible states.
- Small functions, intention-revealing names, decision logic pure and apart from I/O. Reuse what exists (`parse_channel`, `display_name`, `Schedule::wants`, `api()`, `button`, `ActionButton`, `ConfirmButton`, `Filter`).
- Docs change only with behavior or setup. README is the short version; details in `docs/` (`api.md` lists every endpoint: keep it current).
- Keep prose short, in code, commits and docs.

## Working in this repo

- Answer the user concisely.
- Analyze an issue in the code first: find its cause before changing anything.
- Just do the job: don't stop to ask what this file or a sensible default already settles.
- Next.js is v16: read `web/node_modules/next/dist/docs/` before writing Next code (`web/AGENTS.md`).
- A running Tapedeck (compose service `tapedeck`) may be recording real streams. Don't rebuild, restart or send mutating API calls to it unless asked; test in a separate container (other tag, port, config and recordings, a DB copy with `schedules` cleared).
- After a UI change, look at the whole page in a browser at 1920x1080, not just the changed spot, in light and dark and in its loading state (delay `/api/**` with `page.route`): fix misalignment, uneven spacing, wrapping text and unclear labels within the change, mention bigger issues. Screenshots go to `.playwright-mcp/`; close the browser afterwards.
