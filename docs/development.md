[← README](../README.md)

# Development

[CONTRIBUTING.md](../CONTRIBUTING.md) says how a change gets in. [AGENTS.md](../AGENTS.md) has the conventions and a tour of every backend file; [How it works](architecture.md) the bigger picture; [Design system](design.md) the UI's tokens, shared pieces and rules.

**Requirements:** Rust 1.89+ installed with [rustup](https://rustup.rs), Node.js with pnpm 10 or newer, [Streamlink](https://streamlink.github.io/install.html), [yt-dlp](https://github.com/yt-dlp/yt-dlp#installation) (past YouTube streams and other sites), [ffmpeg](https://ffmpeg.org/download.html) and curl (for Kick; Windows has it) on your `PATH`.

```bash
# terminal 1: API on http://127.0.0.1:8080
cd backend
cargo run

# terminal 2: UI with hot reload on http://localhost:3000 (proxies /api to :8080)
cd web
pnpm install
pnpm dev
```

**Tests:** `cargo test` in `backend/` (with `-- --ignored`, the ones that run Streamlink, yt-dlp and ffmpeg); in `web/`, `pnpm test` (component tests) and `pnpm test:e2e` (headless browser tests, four at a time, each worker against a test backend of its own; once before: `pnpm exec playwright install --only-shell chromium`). `cargo fmt`, `cargo clippy --all-targets`, `pnpm lint` and `pnpm typecheck` keep CI green.

**Fuzzing:** `backend/fuzz/` has two targets, `text` (chat lines, playlists, addresses, titles) and `json` (the services' answers). They call what `backend/src/fuzzing.rs` lists; a new parser of something from outside belongs there. With nightly Rust and `cargo install cargo-fuzz`, on Linux or macOS: `cargo +nightly fuzz run text` in `backend/`.

To try a production-like setup without Docker, run `pnpm build` in `web/`, then `cargo run --release` in `backend/`. The backend serves `web/out` at http://127.0.0.1:8080.

## Website

`site/public/` is the website at https://ferrichrome.github.io/tapedeck/: plain HTML, CSS and JavaScript without a build step. A merge that changes it puts it online. To look at it, run `python3 -m http.server -d site/public`.

- The English text is in `index.html`, the German in `language.js`, under the key that the element has in `data-t` (its content) or `data-ta` (its `aria-label`). What the scripts write has both languages side by side in `script.js`. `node site/check.mjs` finds missing German and missing files.
- `scene.js` draws the bay with WebGL. `node site/stills.mjs` makes the pictures in `assets/` from it, and is run again after a change to the scene. It takes Chromium from `web/`, as the browser tests do.
- Facts on the page follow `README.md` and `features.md`. When those change, the page does too.

## Frontend environment variables

The backend's variables (`BIND`, `CONFIG_DIR` …) are under [Installation](installation.md#backend-environment-variables).

| Variable | Default | Purpose |
|---|---|---|
| `API_URL` | *(unset)* | Backend URL to proxy `/api` to, for example `https://recorder-api.example.com`. If it is unset, `pnpm build` creates the static export in `web/out` that the backend serves, and `pnpm dev` proxies to `http://127.0.0.1:8080`. |

> [!NOTE]
> If port 8080 is already in use, run the backend with `BIND=127.0.0.1:9000` and the UI with `API_URL=http://127.0.0.1:9000 pnpm dev`.

## Licenses

Tapedeck is under the [MIT License](../LICENSE), and so is what you contribute. A new dependency needs a license that allows this: MIT, Apache-2.0, BSD, ISC and similar ones do, GPL and AGPL don't. [THIRD-PARTY.md](../THIRD-PARTY.md) says what is built in and what is only started as a program. `scripts/third-party.py` collects the texts for the image; a package that ends up in the browser has to be in its list.

## Adding a service

Most services are best added as an [extension](extensions.md): a program of its own in any language, installed without touching Tapedeck. A service belongs into Tapedeck itself if it needs what extensions can't do, such as past streams or a search by name.

A built-in service is a module in `backend/src/services/`:

1. Add the module with its status (`recorder::Status`), its lookup and its links, and recorded answers of the service in `backend/tests/fixtures/`. `services/kick.rs` is the one to look at first.
2. Add it to `Platform` in `services/mod.rs`. From there the compiler leads you: every question about a service has to be answered, from its name and key prefix to whether it has chat, past streams or categories. `lookup`, `capture` and `channel_url` are in the same file.
3. Ask for its channels in the poll (`poll_platforms` in `recorder.rs`). If it keeps past streams, say how they are found in `finalize.rs` (`backfill`, `fetch_vod`) and `api/vods.rs`.
4. In the web, give it a mark (`icons.tsx`, its color in `globals.css`), a section in Settings (`services.tsx`) and a line in the overview (`settings-overview.tsx`). Everywhere else it appears by itself: the pages take the services from `GET /services`.
5. Cover its parsers with the fixtures, and its row in `every_service_answers_for_itself`.

## Continuous integration

Everything runs on GitHub's own runners. The workflows are in `.github/workflows/`:

| Workflow | Runs on | Does |
|---|---|---|
| `ci.yml` | pull requests, and `main` through `release.yml` | Lints the Rust code, the web UI, the scripts, the Dockerfile and the workflows. Runs the backend's tests (at least 85 % of the lines covered) and the browser tests. Refuses new dependencies with known vulnerabilities. Builds the image for amd64 and arm64, starts each one (`scripts/smoke-test.sh`) and scans it for critical vulnerabilities that have a fix |
| `pull-request.yml` | pull requests | Checks the title against [Conventional Commits](../CONTRIBUTING.md#pull-requests), and that no [AI tool is credited](../CONTRIBUTING.md#ai-tools) |
| `pages.yml` | `main`, when `site/` changes | Puts the [website](#website) on GitHub Pages |
| `codeql.yml` | pull requests, `main`, once a week | Looks for security holes in the web UI, the scripts and the workflows with [CodeQL](https://codeql.github.com), also in pull requests from forks |
| `release.yml` | `main` | Runs `ci.yml` again, keeps the release pull request up to date, publishes the image and the release |
| `fuzz.yml` | once a week | Feeds the parsers of everything that comes from outside with random changes of real answers, 15 minutes each |
| `pinned-versions.yml` | once a week | Opens a pull request for a new version of what Dependabot can't see |
| `scorecard.yml` | `main`, once a week | Rates the repository with [OpenSSF Scorecard](https://scorecard.dev/viewer/?uri=github.com/ferrichrome/tapedeck) |

The jobs run side by side, and a change to documentation or the website alone skips those that build or test the code. **CI passed** sums them up. Builds are cached on `main`, and pull requests start from there. When a browser test fails, the run keeps Playwright's report with traces as an artifact.

Actions are pinned to commits, jobs get only the permissions they need, and [zizmor](https://docs.zizmor.sh) checks the workflows for mistakes.

## Dependency updates

Updates arrive as pull requests and are never merged by themselves. A new version has to be a week old first, by when a compromised one has usually been pulled.

- **Dependabot** (`.github/dependabot.yml`) looks after the crates, the npm packages, the base images with Rust, Node.js, Python and Alpine, the actions, and what CI runs as an image (`.github/tools/Dockerfile`), once a week. It checks Streamlink and yt-dlp every day and waits only two days, because recordings fail until these two know what a platform has changed. Security updates come at once.
- **`scripts/pinned-versions.py`** looks after what Dependabot can't see, with its checksums: whisper.cpp, s6-overlay, corepack, pnpm and gum. `pinned-versions.yml` runs it once a week. A new pin of that kind goes into the script's list. Closing its pull request turns a version down.

The people who use Tapedeck get an update with the next release.

## Releases

`main` can be released at any time. There are no release branches and no release candidates: whoever wants to test what is coming runs the `edge` image, which every change to `main` publishes.

1. [Release Please](https://github.com/googleapis/release-please) keeps a pull request open, **chore(main): release 1.2.3**, with the next version number and its changelog, both made from the titles of the merged pull requests. It changes with every merge.
2. To release, check the changelog, press **Update branch** and merge it once the checks have passed. GitHub holds back the checks of a pull request that a workflow opened; the update starts them, as does **Approve workflows to run** when the branch is up to date already.
3. `release.yml` tags the commit, publishes the image as `1.2.3`, `1.2` and `latest`, and then publishes the GitHub release.
4. Write a summary on top of the release's notes when it has more than a few fixes.

`Release-As: 1.2.3` in a commit's description sets the next version by hand. A published release's tag and files can't be changed: a broken one is replaced by the next. If a run on `main` fails for a reason outside the code, run it again.

The image carries an SBOM and signed provenance, so anyone can check that this repository's workflow built it (the release has the provenance as a file, too):

```bash
gh attestation verify oci://ghcr.io/ferrichrome/tapedeck:latest --repo ferrichrome/tapedeck
```

Tapedeck moved from `Mindus1/tapedeck` to `ferrichrome/tapedeck` in January 2027. Images from before are signed for `--repo Mindus1/tapedeck`. Installs from before the move still pull `ghcr.io/mindus1/tapedeck`, so for a few versions `release.yml` puts every new image there too, signed like the other one. It only adds `TAPEDECK_IMAGE=old-address`, from which Tapedeck tells its admins [what to change](installation.md#the-old-image-address).

The extension catalog that is there from the start moved along, from `Mindus1/tapedeck-extensions` to `ferrichrome/tapedeck-extensions`. Tapedeck 0.6.0 and older still ask for it at the old address, which GitHub forwards as long as there is no repository of that name: never create one there again, nor at `Mindus1/tapedeck`.

## Repository rules

`.github/rulesets/` holds the rules as GitHub enforces them:

- **`main.json`**: `main` changes only through pull requests that pass **CI passed**, **Pull request title** and **No AI credits**, bring no new serious CodeQL finding and have no open review threads. They are squashed, so the history stays a line of one commit per change, each signed by GitHub. A pull request has to be up to date with `main` first. No approval is required, so maintainers can merge their own. The rules hold for admins too: if CI itself is broken, an admin has to switch the ruleset off.
- **`release-tags.json`**: `v*` tags can't be moved or deleted.

After changing a file, import it under **Settings → Rules → Rulesets**, or with `gh api repos/ferrichrome/tapedeck/rulesets/<id> --method PUT --input .github/rulesets/main.json`.

The workflows and the rules rely on these settings of the repository:

- **General:** squash merging only, with the pull request's title as the commit's title and no description; branches are deleted once merged; releases are immutable.
- **Actions → General:** workflows get a read-only token, may create pull requests, and only actions pinned to a commit run.
- **Advanced Security:** private vulnerability reporting, Dependabot alerts and security updates, secret scanning with push protection. CodeQL's default setup stays off, or GitHub refuses the results of `codeql.yml`.
- **Secrets:** `OLD_IMAGE_TOKEN`, a classic token of the account Mindus1 with `write:packages`, for the copy of the image at its old address. It doesn't expire.
- **Labels:** the ones the issue forms name (`gh label list`).
