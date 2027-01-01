[← README](../README.md)

# Write an extension

Twitch, YouTube, Kick and any site that Streamlink or yt-dlp supports are built into Tapedeck. An **extension** adds another service: Tapedeck then lists its channels, checks them, records them and shows them like the built-in ones.

An extension is two things: a **manifest**, which describes the service, and a **program**, which Tapedeck runs in up to three ways:

- `program serve` answers the question "which of these channels are live?"
- `program capture` sends the video of one stream.
- `program chat` sends what is written in its chat, if your extension offers that.

Everything else stays Tapedeck's work: schedules, rules, parts and gaps, joining, chapters, the library, notifications, disk space, the interface. You can write the program in any language. The example is about 165 lines of Python without a single dependency.

- [Try the example](#try-the-example)
- [Make it your own](#make-it-your-own)
- [The folder](#the-folder)
- [The manifest](#the-manifest)
- [`program serve`](#program-serve)
- [`program capture`](#program-capture)
- [`program chat`](#program-chat)
- [Good manners](#good-manners)
- [Testing and finding mistakes](#testing-and-finding-mistakes)
- [Publish it](#publish-it)
- [Sign it](#sign-it)
- [The catalog](#the-catalog)
- [What Tapedeck checks](#what-tapedeck-checks)
- [What extensions can't do yet](#what-extensions-cant-do-yet)

## Try the example

[`docs/examples/demo`](examples/demo) is a complete extension for a made-up service: a web server with one small file per channel. In five minutes you have it recording.

**1. Start the made-up service.** In an empty folder, make a live stream (a test picture with a tone) and a channel called `anna` that is live with it:

```bash
echo '{"live": true, "id": "1", "title": "My first stream", "video": "http://127.0.0.1:9000/live.m3u8"}' > anna.json
ffmpeg -nostdin -loglevel error -re -f lavfi -i testsrc2=s=1280x720:r=30 -f lavfi -i sine \
  -c:v libx264 -g 60 -pix_fmt yuv420p -c:a aac -f hls -hls_time 2 live.m3u8 &
python3 -m http.server 9000
```

**2. Install the extension.** Copy the folder into Tapedeck's config folder:

```bash
mkdir -p config/extensions
cp -r docs/examples/demo config/extensions/
```

Then press **Reload** under *Settings › Extensions*. Tapedeck reads the folder again, without a restart (0.2.0 needs one).

**3. Set it up.** *Settings › Services* now has **Demo**. Enter `http://127.0.0.1:9000` as the server and save.

**4. Record.** Press <kbd>Ctrl</kbd>+<kbd>K</kbd>, type `demo:anna` and record it. The recording shows up on the Now page within seconds.

**5. Play with it.** Change `"live": true` in `anna.json` and watch what happens at the next check:

| `"live"` | Tapedeck |
|---|---|
| `false` | the stream is over: the recording is saved |
| `"break"` | the stream can't be recorded right now: the recording waits, and goes on in the same file once it is `true` again |

And write something into its chat, which the recording's page shows beside the video a few seconds later:

```bash
echo '{"user": "Mia", "text": "Good morning!"}' >> anna.chat
```

> [!TIP]
> If Tapedeck runs in Docker, `127.0.0.1` is the container itself. Use your computer's address in the network instead, in `anna.json` and in the settings.

## Make it your own

1. Copy `docs/examples/demo` and name the folder after your service's `id`, in small letters: `config/extensions/myservice/`.
2. In `installed.json`, change `id`, `prefix`, `name`, `hosts` and `channel_url`, and list the settings you need.
3. In `1.0.0/program`, change `check()`: ask your service about one channel and return its state.
4. Change `resolve()`, so a pasted link finds the channel.
5. If ffmpeg can open your service's streams, `capture()` can stay as it is.
6. Change `chat()` so it reads your service's chat, or remove it and the `"chat": true` in `installed.json`.
7. Press **Reload** under *Settings › Extensions*, now and after every change. *Settings › Backup and system* shows the log, with every line your program writes to stderr.

**Reload** starts every program anew. What is being recorded meanwhile goes on with the old one. If a changed `installed.json` can't be used, what ran before stays in service, and the page says what is wrong.

## The folder

```
config/extensions/
└── demo/                  named after the id
    ├── installed.json     the version and the manifest
    ├── 1.0.0/
    │   └── program        what Tapedeck runs (program.exe on Windows)
    └── data/              yours: Tapedeck makes it and never looks inside
```

`installed.json`:

```json
{
  "version": "1.0.0",
  "manifest": { "api": 1, "id": "demo", "…": "…" }
}
```

The program is **one file** that the system can run: a script with a first line like `#!/usr/bin/env python3`, or a compiled program. The Docker image has Python 3, ffmpeg, ffprobe, curl, streamlink, yt-dlp and Node.

## The manifest

```json
{
  "api": 1,
  "id": "demo",
  "prefix": "demo",
  "name": "Demo",
  "icon": { "path": "M12 2a10 …", "color": "#f97316" },
  "hosts": ["demo.example"],
  "channel_url": "https://demo.example/{channel}",
  "qualities": ["best", "720p", "worst"],
  "categories": true,
  "chat": true,
  "placeholder_title": "{channel}'s stream",
  "about": { "en": "Records …", "de": "Nimmt … auf" },
  "settings": [
    { "key": "token", "type": "secret", "label": { "en": "Access token" }, "hint": { "en": "Sent along with every request." } }
  ],
  "held": { "break": { "en": "On a break", "de": "In der Pause" } }
}
```

| Field | | |
|---|---|---|
| `api` | required | `1`, the version of what this page describes |
| `id` | required | The service's name for machines: 2 to 32 small letters and digits, beginning with a letter. It names the folder and the settings, so it never changes. |
| `prefix` | required | What its channels are kept under: `demo` makes `demo:anna`. Up to 16 small letters and digits. It never changes either. |
| `name` | required | The service's name for people |
| `icon` | | The service's mark, see below. Without one it has a plug. |
| `qualities` | required | What the quality picker offers. The first one is `best`. |
| `hosts` | | The service's domains. A link to one of them, or to a subdomain, belongs to your extension. |
| `channel_url` | | A channel's page, with `{channel}`; `https` only. Leave it out if no single pattern fits all channels, and send each one's [`page`](#check) instead. |
| `categories` | | Whether streams have a category (a game, a topic). It turns on the rule "Only these categories". |
| `chat` | | Whether your program can read the chat, see [`program chat`](#program-chat). It is then saved with every recording unless a channel's rules say otherwise, and channels can be [simulcast twins](features.md#what-gets-recorded). Tapedeck 0.2.0 and older ignore it. |
| `placeholder_title` | | The title you send while the service doesn't tell the real one, with `{channel}`. Tapedeck replaces it as soon as there is a real title. |
| `about` | | What *Settings* says about the service: what it needs, what it can't do |
| `settings` | | What the user can set, see below |
| `held` | | What to call the reasons a stream is on but can't be recorded, by the `reason` you send |

**Texts** for people are either one string or one for each language: `{ "en": "…", "de": "…" }`. English is shown where the reader's language is missing.

**The icon** is one filled shape in one color, like the marks of Twitch and Kick. `path` is what an SVG `<path>` has in its `d`, drawn on a grid of 24 by 24 and up to 8000 characters long. `color` is written like `#f97316`; Tapedeck makes it darker or lighter where it couldn't be seen, and without it the icon is gray. [Simple Icons](https://simpleicons.org) has the marks of many services in this form. Tapedeck 0.2.0 and older show the plug.

**Settings** are shown under *Settings › Services*, in your order. Each has a `key` (small letters, digits, `_`), a `label`, maybe a `hint`, and a `type`:

| `type` | |
|---|---|
| `text` | a line of text |
| `secret` | a password or token: never shown again once it is saved |
| `proxy` | an address like `socks5://user:password@host:1080`, whose password is masked |

Your program gets all of them, with `""` for those that aren't set. Tapedeck replaces the values of `secret` and `proxy` settings with `****` in your log lines, in `error` and in `problem`: many libraries put the whole address of a request into their error texts.

## `program serve`

Tapedeck starts `program serve` when it first needs it and keeps it running. Both sides write **one JSON object per line**: Tapedeck to your stdin, you to your stdout. Anything you want in Tapedeck's log goes to stderr.

```mermaid
sequenceDiagram
    participant T as Tapedeck
    participant P as program serve
    T->>P: hello (settings, data folder)
    loop every check, 60 seconds apart by default
        T->>P: check: anna, bob, mia
        P-->>T: anna is live
        P-->>T: bob is offline
        P-->>T: mia is on a break
        P-->>T: done
    end
    T->>P: resolve: a pasted link
    P-->>T: anna
```

Every request but `hello` and `settings` has an `id`. Repeat it in each line of your answer. Lines may come in any order, also mixed with the answers to other requests. Ignore fields you don't know: new ones may be added.

### `hello`

The first line, once:

```json
{"hello": {"api": 1, "tapedeck": "0.2.0", "settings": {"server": "http://nas:9000", "token": ""}, "data": "/config/extensions/demo/data"}}
```

`data` is a folder for whatever you want to keep. There is no answer.

### `settings`

The user saved the settings. From now on use these; there is no answer.

```json
{"settings": {"server": "http://nas:9001", "token": "abc"}}
```

### `check`

Which of these channels are live?

```json
{"id": 7, "check": [{"channel": "anna", "recording": {"stream": "42", "since": 1793548800}}, {"channel": "bob"}]}
```

Answer with one line for each channel, **as soon as you know it**: each counts at once, so a slow channel holds up no other. Then say that you are done:

```json
{"id": 7, "channel": "bob", "state": "offline"}
{"id": 7, "channel": "anna", "state": "live", "name": "Anna", "stream": {"id": "42", "title": "Morning show", "capture": "https://…"}}
{"id": 7, "done": true, "problem": null}
```

**The state of a channel:**

| `state` | It means | Tapedeck |
|---|---|---|
| `live` | the stream can be recorded; needs `stream` | records it |
| `offline` | there is no stream | ends the capture, and saves the recording once the channel has been offline for the wait set in the rules |
| `held` | the stream is on but can't be recorded right now, for the `reason` you give | ends the capture, but keeps the recording open until the channel is `live` again or `offline` |
| `missing` | there is no such channel | waits a while, then treats it as offline |
| `unknown` | you couldn't find out; `error` says why | decides nothing |

Keep `offline` and `unknown` apart: a single `offline` ends a running capture. **Never answer `offline` because a request failed,** or because your service's list is a minute behind.

A line that makes no sense, like a `live` one without a stream id, costs only that channel: Tapedeck logs why and goes by its last answer. Where your service has nothing to say, leave the field out or send `null`.

**A line can also have:**

| Field | |
|---|---|
| `name` | the channel's name for people; without it, the channel itself |
| `picture` | the address of its picture, `https` only |
| `page` | the address of its page, for a service whose channels don't all fit `channel_url`: `https` only, and on one of your `hosts`. Tapedeck links to it, writes it into the recordings' tags and keeps the last one you sent, so a line may leave it out. Parameters that look like a secret (`token`, `key` …) are removed. |
| `reached` | with `unknown`: `false` if the service gave no answer at all, not even an error. It helps Tapedeck tell that its own connection is down. Leave it out if a proxy may be the cause. |

**A stream has:**

| Field | |
|---|---|
| `id` | required: what tells this stream from the channel's next one. It has to stay the same for as long as the stream goes on, also after a `held`. |
| `title`, `category`, `language` | as the service gives them; `language` like `en` |
| `viewers` | how many are watching |
| `started_at` | when it began, in Unix seconds; leave it out if you only know when you first saw it |
| `capture` | up to 8 KB of whatever you need to start the capture, such as the stream's address. It comes back to `program capture`, and is never logged or shown. |
| `chat` | the same for the chat, such as the number of its room. It comes back to `program chat`. |

> [!NOTE]
> **No stream id?** Use the start time. If the service doesn't tell that either, use the time you first saw the stream. `recording` helps you keep it: it is the recording Tapedeck still has open for the channel, with the stream id you gave (`stream`) and when it began (`since`). After a restart you remember nothing, but Tapedeck does.

`problem` in the last line is the service's status in *Settings*: a text if something is wrong with all of it ("The token has expired"), else `null`.

A check with `"urgent": true` is one that someone is waiting for in the interface. Answer it while a long check is running, for instance in a thread of its own. Tapedeck waits 20 seconds.

### `resolve`

What channel does this mean? It is whatever someone typed or pasted: a link, a link without its `https://`, or a key like `demo:Anna`.

```json
{"id": 9, "resolve": "https://demo.example/Anna/about"}
```

```json
{"id": 9, "channel": "anna"}
```

Or `"channel": null` if it means none. Always give the same spelling for the same channel. A channel can have letters, digits, `.`, `_` and `-`, up to 64 of them.

### `renew`

A running capture asked for a new address (see [below](#a-new-address)). Answer with a `check` line for the channel: with a new `capture` if it is still live, else with its state. `offline`, `held` and `missing` end the capture; with `unknown` it gets `null` and can ask again.

```json
{"id": 10, "renew": "anna"}
```

## `program capture`

One process for each capture. Its first line of input says what to record:

```json
{"channel": "anna", "quality": "720p", "stream": "42", "capture": "https://…", "settings": {"…": "…"}, "data": "…"}
```

- **stdout** is the video, as **MPEG-TS** (best) or Matroska, with codecs that fit into MPEG-TS: H.264 or HEVC with AAC, MP3 or AC-3. Start as soon as you can. Tapedeck cuts it into parts and never re-encodes it.
- **stderr** is for the log.
- **stdin stays open.** Read it: when it closes, end the capture. You have 5 seconds to finish, then the process is killed, with everything it started. A program that just hands over to ffmpeg doesn't notice, so its last seconds are cut off.
- **The exit code** says how it ended: `0` if the stream is over or you were told to stop, anything else if it failed. The last 20 lines of stderr are then kept with the recording.

If the stream goes on after a capture ended, Tapedeck starts the next one, and notes the gap in the recording.

`quality` is one of your `qualities`. If the stream doesn't have it, take the next lower one. `capture` is what your latest answer about the channel had, also the answer to an urgent check, or an empty text if it had none. Then ask for [an address](#a-new-address) before anything else.

### A new address

Many services give addresses that run out after a while. Don't ask the service from the capture: `serve` may be asking it at the same moment, and together you are too fast. Write this line to **stderr** instead:

```json
{"renew": true}
```

Tapedeck passes the question to `serve` and writes the answer to your stdin:

```json
{"capture": "https://…"}
```

Ask for one at a time. `null` means that there is none right now: try again a little later, or give up with an exit code other than 0. If the channel isn't live any more, your stdin closes.

## `program chat`

Only with `"chat": true` in the manifest. Tapedeck runs one process for each channel whose chat a recording saves: its own, and those of its simulcast twins, which may be on your service while another one's stream is recorded. Its first line of input says which chat:

```json
{"channel": "anna", "stream": "42", "chat": "room 7", "since": 1793548800.25, "settings": {"…": "…"}, "data": "…"}
```

`chat` is what your latest answer about the channel had in its stream, or an empty text. Then write one line to **stdout** for each message, as soon as it is there:

```json
{"sent_at": 1793548812.5, "user": "Mia", "text": "Good morning :wave:", "color": "#1e90ff", "badges": ["moderator"], "emoji": {":wave:": "https://demo.example/wave.png"}}
```

| Field | |
|---|---|
| `user` | required: who wrote it, up to 100 bytes |
| `text` | what they wrote, up to 2,000 bytes; it can only be missing with a `kind` or an `amount` |
| `sent_at` | when, in Unix seconds, with decimals if you have them. Without it, it is the moment the line arrives. |
| `color` | the color of the name, like `#1e90ff`, if the service has one |
| `badges` | any of `broadcaster`, `moderator`, `vip`, `subscriber`, `member`, `founder` and `verified` |
| `emoji` | the pictures in the text: each word that is one, with its `https` address |
| `amount` | what was paid with the message, as the service writes it (`"5 €"`), up to 40 bytes. It makes the message stand out, and the seek bar marks it. |
| `kind` | `member` for someone who became one, `gift` for something given to others |

- **Messages from `since` or before** are left out. That is when the recording started or, if the program runs again, when the last message was written that is saved. So you can send the latest messages when you connect, and if your service keeps older ones, all that were written after `since`. Send them in the order they were written.
- **Each message once.** Within one run, Tapedeck doesn't look for repeated ones.
- **End when the stream is over.** Tapedeck starts you again with the channel's next one. It may not notice by itself that a twin's stream has changed.
- **stdin stays open,** as with `capture`: when it closes, end within 5 seconds. That happens when the recording is over, but also when its rules change or your extension is updated.
- **If the program ends by itself**, Tapedeck starts it again while the channel is live, after 5 seconds at the earliest and up to 5 minutes later if it keeps ending soon after its start. So when the connection breaks, you can just end, with an exit code other than 0 if something went wrong. A chat may be quiet for hours, so only you can tell when a connection is dead.
- **stderr** is for the log.

## Good manners

- **Be gentle.** Space out your requests, and send several channels in one if the service allows it.
- **Say who you are**, unless the service only talks to browsers.
- **Don't use an account** if you can do without. If you need one, ask for a token, never for a password.
- **Respect the service's terms and the people in the stream.** Don't get around payment, age checks or privacy settings.
- **Take only what you need.** Your program runs with Tapedeck's rights. Write to `data` and nowhere else.
- **Clean up after yourself.** A program that ends has to end what it started itself, such as an ffmpeg: on Windows nothing else does.

## Testing and finding mistakes

**Without Tapedeck.** All three commands are ordinary programs, so you can talk to them in a terminal:

```bash
cd config/extensions/demo/1.0.0

(echo '{"hello": {"api": 1, "settings": {"server": "http://127.0.0.1:9000", "token": ""}, "data": "."}}'
 echo '{"id": 1, "check": [{"channel": "anna"}, {"channel": "bob"}]}'
 sleep 3) | ./program serve
```

```bash
(echo '{"channel": "anna", "quality": "best", "stream": "1", "capture": "http://127.0.0.1:9000/live.m3u8", "settings": {}, "data": "."}'
 sleep 10) | ./program capture | ffprobe -hide_banner -
```

ffprobe should list a video and an audio stream. It hangs up once it knows enough, so errors from ffmpeg after that are fine.

What you append to `anna.chat` meanwhile comes out as messages here:

```bash
(echo '{"channel": "anna", "stream": "1", "chat": "", "since": 0, "settings": {"server": "http://127.0.0.1:9000", "token": ""}, "data": "."}'
 sleep 30) | ./program chat
```

**With Tapedeck.** *Settings › Services › (your service)* shows what is wrong: that the program can't start, why it stopped, or the `problem` you sent. *Settings › Backup and system* has the log; at the level *debug* it also has the `error` of every `unknown`.

| If … | look at |
|---|---|
| the service doesn't appear | *Settings › Extensions* after **Reload**: what is wrong with the manifest stands beside its name, and in the log |
| "The extension's program can't start: Permission denied" | `chmod +x program`; and whether the config folder is mounted with `noexec` |
| "it sent a line that isn't an answer" | something else writes to stdout: a stray `print`, or a library that logs there. Only answers belong there. |
| "no answer for 120 s" | a request that was never answered to the end: an error in a thread, for instance, so that the `done` never came |
| Tapedeck says "didn't answer", but you did | the output is still in a buffer: flush after every line (`print(…, flush=True)`) |
| a recording never starts though the channel is `live` | the capture's lines in the log, and the second command above |
| the chat stays empty | the log, and the third command above. A line that isn't a message is logged once for each run. |
| the recording splits in two | the stream's `id` changed while it went on |

## Publish it

People install extensions from **catalogs**, under *Settings › Extensions*. A catalog is one file, `catalog.json`, in a GitHub repository or on any web server with `https`. Everyone can have one: whoever adds your repository's address to their Tapedeck sees your extensions and gets their updates.

[`docs/examples/catalog/`](examples/catalog) has what a repository needs, with a workflow that does the publishing:

```
your-repository/
├── .github/workflows/publish.yml    adds each release to the catalog
├── publish.py                       what the workflow runs, and what signs a version
├── catalog.json                     the catalog
├── manifest.json                    your manifest: the "manifest" part of installed.json
└── program                          your program
```

1. Create a public repository with these files. In `catalog.json`, fill in the catalog's name and your extension's `id`, description and homepage.
2. Write a release on GitHub with a tag such as `v1.0.0`. The workflow adds the program to the release, and the version with its checksum to `catalog.json`. The release's text is shown to people as what is new. Pre-releases aren't published.
3. In Tapedeck, open *Settings › Extensions* and add `https://github.com/<you>/<repository>` under **Catalogs**. Your extension is listed there and can be installed.

For the next version, change the files and write the next release. Whoever has your extension is told of it within a day, with what is new, and finds **Update to 1.1.0** beside it. Those who switched on **Update automatically** get it without doing anything, once their Tapedeck has known the version for 3 days: they trust whoever runs the catalog with every version to come, so look after who can write to its repository, and [sign your versions](#sign-it).

> [!TIP]
> Try a catalog before you publish it, in a copy of the repository: put your program into `dist/any`, run `python3 publish.py 1.0.0 http://127.0.0.1:9100/dist dist` and `python3 -m http.server 9100`, and add `http://127.0.0.1:9100/catalog.json` in Tapedeck. Plain `http` works only for the computer Tapedeck runs on. With Docker that is the container, so run Tapedeck for this [from its source](development.md).

**An update while a recording runs** leaves that capture to the old program, but its questions for a [new address](#a-new-address) go to the new one. So what `capture` means has to stay the same, or the capture ends and the next one starts with the new version. A chat goes on with the new program as soon as the old one has ended.

**An automatic update** waits 3 days, so that there is time to notice a bad version. They count from when that Tapedeck first saw it, and anew if its program or manifest is exchanged under the same number. Then it is tried before it replaces anything: Tapedeck starts the new `program serve` beside the one that is running, in the same `data` folder, and sends it a `check` of all the channels, whose list is empty if there are none. Every channel needs an answer, where `unknown` is one. If a line can't be used, a channel is left out, the `done` doesn't come (nothing for 2 minutes, or not within 10), or Tapedeck stops meanwhile, the old version stays, Tapedeck tells the user why, and that version isn't tried again: fix it in a new one. So leave what is in `data` in a form that the version before can still read, and don't lock it. A version with a setting that the one before didn't have is never installed automatically, as someone may have to fill it in.

**Compiled programs:** build one file per system in the workflow and put them into `dist/` as `linux-x86_64` and `linux-aarch64` in place of `any`. Link them statically (for Rust, the `…-unknown-linux-musl` targets), so they run in the Docker image and on any Linux.

**Several extensions** can share a catalog: add an entry for each to `catalog.json`. The files don't have to be in the same repository, and the extensions don't have to be yours: you can [sign](#sign-it) what others publish.

## Sign it

Whoever can write to a catalog can publish a program of their own in it, with a checksum that fits. A signature prevents that: you sign each version with a private key that stays with you, and a Tapedeck that knows your public key installs nothing else from your catalog. Older versions of Tapedeck ignore the signatures and go on as before.

`publish.py` signs with OpenSSL 3, or 3.5 for an [ML-DSA key](#two-kinds-of-keys) (`brew install openssl@3` on macOS, whose own `openssl` is another program).

**Make a key**, once, outside the repository. It asks for a password and says what your public key is:

```bash
python3 publish.py new-key ~/tapedeck-key.pem
```

- **Keep a copy** of the file and its password in a safe place. Without it, you can't publish a version that people get without a warning.
- **Never put it into the repository.** Whoever has the file and its password can publish in your name.
- **Tell people your public key** somewhere other than in the catalog: on your website, or in a README when the catalog is on another host. Best give them the address with it, `https://github.com/<you>/<repository>#key=ed25519:…`: a catalog with another key can't be added with that. Someone who wants to fool a new user then has to change both places.

**Sign a version** on your own computer. Write the release first, as before. Then, in the repository, with the same program in `dist/` that is in the release:

```bash
git pull
mkdir -p dist && cp program dist/any
CHANGES="Asks the service less often." python3 publish.py 1.1.0 \
  https://github.com/<you>/<repository>/releases/download/v1.1.0 dist ~/tapedeck-key.pem
git commit -m "Catalog: v1.1.0" catalog.json && git push
```

It computes the checksums from the files in `dist/`, shows what it is about to sign, and asks. The first signed version puts your key into `catalog.json`. From then on a version without a signature isn't offered any more, so sign the ones you want to keep, too. The workflow then only adds the program to the release: a version in the catalog without its signature would be no use to anyone.

> [!NOTE]
> The workflow can also sign, with the key file and `KEY_PASSWORD` as GitHub secrets, and `echo y |` before the command to answer its question. But then access to your GitHub account is enough to sign, and that is what the signature should protect from. If you want it anyway, keep both in an environment that only your main branch can use and that waits for your approval, as [Tapedeck's own catalog](https://github.com/ferrichrome/tapedeck-extensions/blob/main/.github/workflows/sign.yml) does.

**Sign what is listed already**, such as the versions from before you had a key, or an extension that someone else publishes and you added by hand:

```bash
python3 publish.py sign ~/tapedeck-key.pem
```

It loads every program that isn't signed yet, compares it with its checksum in the catalog, shows what it is about to sign, and asks. Your signature says that this very program may be installed from your catalog, so look at what others give you first.

**Change the key** when you want another one, or when someone else may have the old one:

```bash
python3 publish.py new-key ~/new-key.pem
python3 publish.py change-key ~/tapedeck-key.pem ~/new-key.pem
```

The new key can be of [the other kind](#two-kinds-of-keys). This signs it with the old one, notes that in `key_history`, and signs the versions in the catalog again. Tapedeck takes the new key over by itself and says so under *Activity*. Leave all entries in `key_history`: a Tapedeck that was off for months follows them one by one.

**If the key is lost**, make a new one, take `key` and `key_history` out of `catalog.json`, and publish and sign your versions again. Everyone who has your catalog gets a warning, and nothing from it until they accept the new key in *Settings › Extensions*. So publish the new key where they can compare it, and say why it changed.

**If it was stolen**, change it at once, and tell people: whoever has the old key and gets at your catalog can sign a change to a key of their own. Look through what `change-key` shows before you say yes, as the thief may have signed versions in your catalog.

### Two kinds of keys

`new-key` makes an Ed25519 key. With `ml-dsa-65` at the end it makes an ML-DSA-65 key, which is also safe from quantum computers:

```bash
python3 publish.py new-key ~/new-key.pem ml-dsa-65
```

**Stay with Ed25519 for now.** No quantum computer can break it today, and Tapedeck 0.4.0 and 0.5.0 don't know ML-DSA: for a catalog with such a key they say "It needs a newer Tapedeck". What people have installed from it goes on there, but gets no updates until they update Tapedeck.

**Change to ML-DSA** with `change-key` once most people have a newer Tapedeck, but while Ed25519 is still safe. Later, an attacker could sign a change of keys as well.

An ML-DSA key is about 2,600 characters long, so its fingerprint is shown in its place, by `publish.py` and in Tapedeck: `sha256:` and 43 characters. Give people that one to compare, and the address `https://github.com/<you>/<repository>#key=sha256:…`. The address also works after later changes of keys, for as long as `key_history` leads from that key to the current one. An address with an Ed25519 key fits only that key, so replace yours after the change.

An ML-DSA signature takes 4.4 KB for each version, an Ed25519 one 86 bytes. With many versions, look at your catalog's size: there is a [limit](#the-catalog).

## The catalog

```json
{
  "name": "Anna's extensions",
  "key": "ed25519:NEW",
  "key_history": [{ "key": "ed25519:NEW", "signed_by": "ed25519:OLD", "signature": "…" }],
  "extensions": [
    {
      "id": "demo",
      "description": { "en": "Records …", "de": "Nimmt … auf" },
      "homepage": "https://github.com/anna/tapedeck-demo",
      "versions": [
        {
          "version": "1.1.0",
          "changes": "Asks the service less often.",
          "manifest": { "api": 1, "id": "demo", "…": "…" },
          "files": {
            "any": { "url": "https://github.com/anna/tapedeck-demo/releases/download/v1.1.0/any", "sha256": "9f86d0…" }
          },
          "signed": "{\"id\":\"demo\",\"version\":\"1.1.0\",\"changes\":\"…\",\"manifest\":{…},\"files\":{\"any\":\"9f86d0…\"}}",
          "signature": "…"
        }
      ]
    }
  ]
}
```

| Field | |
|---|---|
| `name` | What the catalog is called, up to 100 characters. |
| `id` | The extension's `id`, as in its manifest. |
| `description`, `changes` | Optional: what it is and what a version brings. A text, or one per language, without formatting. Activity and notifications have the beginning of the English `changes`, up to 300 characters, in one line. |
| `homepage` | Optional: an `https` address with more about it. |
| `version` | Numbers with dots. Tapedeck offers the highest one whose manifest has an `api` it knows, so keep the old versions in the file for people with an older Tapedeck. |
| `manifest` | The [manifest](#the-manifest) of that version. |
| `files` | The program for each system, as `<os>-<architecture>` (`linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `macos-aarch64`), or `any`. `url` has to be `https` (or on the computer Tapedeck runs on, to try it out), and `sha256` is the file's checksum: a download with another one isn't installed. |
| `key` | Optional: your public key, `ed25519:` and its 32 bytes or `ml-dsa-65:` and its 1,952 bytes. With it, every version needs `signed` and `signature`. |
| `key_history` | Each change of keys: the new `key`, the one before as `signed_by`, and its `signature` of `tapedeck-key-v1`, a line break and the new key. |
| `signed` | What you signed, as a text that is itself JSON: `id`, `version`, `changes`, `manifest`, and `files` with each system's checksum. In a catalog with a key, Tapedeck takes all of this only from here. The fields beside it are for versions of Tapedeck that don't know signatures, except for each file's `url`. |
| `signature` | The signature of `tapedeck-extension-v1`, a line break and the text in `signed`. Like the one in `key_history`, it is of the kind of the key it was made with: Ed25519, or ML-DSA-65 with an empty context. |

Keys and signatures are in base64url without padding. So is a fingerprint, the SHA-256 of an ML-DSA key's 1,952 bytes.

- A repository's catalog is read from its default branch. An address with `/tree/<branch>` takes that branch instead.
- A catalog can be 10 MB, a program 100 MB. Tapedeck 0.5.0 and older can't read a catalog over 1 MB at all, so keep yours below that for as long as people use them, for example by leaving out old versions of your extensions.
- Tapedeck reads all catalogs while someone has *Settings › Extensions* open, and once a day those that something is installed from. It updates an extension by itself only where that is switched on.
- Tapedeck remembers a catalog's key when it is added, or when it first sees one, also after the catalog is taken off the list. From then on that one counts, and a new one only if `key_history` leads to it.
- An older version never replaces a newer one that is installed.
- An extension gets its updates from the catalog it was installed from. `id` and `prefix` can't change with an update, since people's channels are kept under them. For the same reason, an extension can't take the prefix of another one that was removed while its channels are still there.

## What Tapedeck checks

Whatever your program sends is checked like any other input from outside, and it has these limits:

| | |
|---|---|
| One line | up to 1 MB, a chat message up to 64 KB |
| Chat messages | up to 60,000 in a minute, then the program is ended and started again |
| No line for a request for 2 minutes | the program is ended and started again |
| The program ends | the next check starts it again, after 5 seconds at the earliest, then after 10, 20 … up to 5 minutes; a finished check sets that back |
| `urgent`, `resolve`, `renew` | 20 seconds, then only that request fails |
| An answer about a channel | counts for a little over 2 minutes, longer if your checks take longer; then the channel is `unknown` |
| The environment | only `PATH`, `HOME` (on Windows also `USERPROFILE`; your `data` folder), the time zone, the language and the temporary folder. Settings come over stdin, never as variables or arguments. |

## What extensions can't do yet

A search by name, lists of past streams, filling gaps from them, and importing followed channels are for the built-in services only. A service without them works fine: Tapedeck leaves out what it can't do.

If your service needs one of them, or something here is unclear, [open an issue](https://github.com/ferrichrome/tapedeck/issues/new/choose).
