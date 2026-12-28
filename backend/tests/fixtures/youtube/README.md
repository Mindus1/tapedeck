# YouTube fixtures

Captured 2026-10-31 without cookies. InnerTube calls used the WEB client (`clientVersion` 2.20261029.11.00, `hl=en`, `gl=US`). Every file is trimmed to the fields a parser reads. Tokens are `<name>` placeholders, viewers are `@viewerN`/`UCviewerN…`, and message text is `chat text`.

| File | Source |
|---|---|
| `player_live.json` | `player`, 24/7 live (Lofi Girl). WEB returns `UNPLAYABLE` for playable videos; use `videoDetails`/`microformat`. |
| `player_upcoming.json` | `player`, scheduled stream (`LIVE_STREAM_OFFLINE`). |
| `player_postlive.json` | `player`, ended about 15 min earlier (`isPostLiveDvr`). |
| `player_ended.json` | `player`, ended hours earlier and processed into a VOD. |
| `player_members.json` | `player`, members-only (`playerLegacyDesktopYpcOfferRenderer`). |
| `resolve_handle.json` | `navigation/resolve_url` for `https://www.youtube.com/@LofiGirl`. |
| `browse_streams.json` | `browse` streams tab (`params` `EgdzdHJlYW1z8gYECgJ6AA==`): live, upcoming, ended. |
| `next_live.json` | `next`: concurrent viewers and the chat continuation. |
| `live_chat.json` | `live_chat/get_live_chat` with `invalidationContinuationData`, one action of each kind seen live, collected from several responses. |
| `live_chat_timed.json` | The `timedContinuationData` variant. |
| `live_chat_replay.json` | `live_chat/get_live_chat_replay`: Super Chat, memberships, tickers, custom emoji. |
