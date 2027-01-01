# Third-party software

Tapedeck itself is under the [MIT License](LICENSE). It is built from and works with software by others, under licenses of their own.

## Built into Tapedeck

| | What it is | Licenses |
|---|---|---|
| **Server** | the Rust crates in [`backend/Cargo.lock`](backend/Cargo.lock), linked into the program, SQLite among them | MIT, Apache-2.0, BSD, ISC, Zlib, 0BSD, Unicode, CDLA-Permissive-2.0; SQLite is in the public domain |
| **Web UI** | [Next.js](https://nextjs.org), [React](https://react.dev), [hls.js](https://github.com/video-dev/hls.js), [SWC's helpers](https://swc.rs) and [Tailwind CSS](https://tailwindcss.com) | MIT, Apache-2.0 |
| **Fonts**, also on the website | [Geist and Geist Mono](https://github.com/vercel/geist-font) | [SIL Open Font License 1.1](docs/licenses/Geist.txt) |

The Docker image has the full license texts under `/usr/share/licenses/tapedeck/`. [`scripts/third-party.py`](scripts/third-party.py) collects them from the packages when the image is built.

## Programs Tapedeck runs

These are separate programs. Tapedeck starts them and contains none of their code. The Docker image brings them along, unmodified; elsewhere you install them yourself, or `install.sh` does.

| | What for | License |
|---|---|---|
| [FFmpeg](https://ffmpeg.org) | cutting, joining and transcoding video | GPL-2.0-or-later, as Alpine Linux builds it |
| [Streamlink](https://streamlink.github.io) | live streams | BSD-2-Clause |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | past YouTube streams and other sites | Unlicense |
| [Python](https://www.python.org) | runs Streamlink and yt-dlp | PSF-2.0 |
| [Node.js](https://nodejs.org) | YouTube's player code, for yt-dlp | MIT |
| [curl](https://curl.se) | requests to Kick | curl |
| [whisper.cpp](https://github.com/ggml-org/whisper.cpp) | transcripts on your own computer, optional | MIT |
| [s6-overlay](https://github.com/just-containers/s6-overlay) | starts and supervises Tapedeck in the image | ISC |

The image is based on [Alpine Linux](https://alpinelinux.org). FFmpeg, curl, Node.js, Intel's video drivers and the system's libraries are its packages; their sources and build scripts are in [Alpine's repository](https://gitlab.alpinelinux.org/alpine/aports). Streamlink's and yt-dlp's Python packages are listed in [`docker/requirements.txt`](docker/requirements.txt).

Whisper's speech models are downloaded only when you pick one, from [Hugging Face](https://huggingface.co/ggerganov/whisper.cpp) (MIT).

## Services

Twitch, YouTube, Kick, Discord, Telegram and the other services Tapedeck works with belong to their owners. Their names and marks are used only to say what is meant. Tapedeck isn't affiliated with any of them.
