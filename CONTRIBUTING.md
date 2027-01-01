# Contributing

Bug reports, ideas, documentation and code are all welcome.

- **Something doesn't work, or you have an idea:** [open an issue](https://github.com/ferrichrome/tapedeck/issues/new/choose). The forms ask for what's needed to help.
- **A security problem:** report it privately, see [SECURITY.md](SECURITY.md).
- **Another service:** [write an extension](docs/extensions.md). It needs no change to Tapedeck, and you publish it yourself.
- **A larger change to Tapedeck:** open an issue first, so the direction is clear before you put work into it.

Everyone here follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Working on the code

[Development](docs/development.md) has what to install, how to run Tapedeck from source and how to test it. [How it works](docs/architecture.md) explains the recording pipeline, and [Design system](docs/design.md) the UI.

Tapedeck follows [Furēmu](https://github.com/ferrichrome/furemu), the design system and handbook it shares with its siblings, as it is on GitHub now. [Its rules in short](https://github.com/ferrichrome/furemu/blob/main/RULES.md) are worth reading first, for people and for agents. A check in every pull request compares the two and says how to take over what has changed.

## Pull requests

1. Fork the repository and cut a branch from `main`.
2. Keep to one change per pull request, with tests for what it changes. Update the documentation when behavior or setup changes.
3. Give the pull request a title in the form below. The checks run by themselves; for your first contribution, a maintainer starts them.

Pull requests are squashed into one commit named after their title. The titles follow [Conventional Commits](https://www.conventionalcommits.org), because the changelog and the next version number are made from them:

| Title | For | In the next release |
|---|---|---|
| `feat: …` | something new for the people who use Tapedeck | minor version, 1.2.0 → 1.3.0 |
| `fix: …`, `perf: …` | a fix, something faster | patch version, 1.2.0 → 1.2.1 |
| `feat!: …`, `fix!: …` | a change that breaks an existing setup | major version, 1.2.0 → 2.0.0 (before 1.0, minor) |
| `revert: …`, `deps: …` | something taken back, an update of something Tapedeck ships | patch version |
| `docs: …`, `refactor: …`, `style: …`, `test: …`, `build: …`, `ci: …`, `chore: …` | anything else | not in the changelog |

An area in parentheses is optional: `fix(player): keep the volume between recordings`. Write the title for someone who reads the changelog and doesn't know the code.

## AI tools

You may use them, but the work is yours: you have read it, understood it and tested it, and you answer the questions about it.

**No commit names an AI tool as author or co-author**, and no pull request description says that one generated it. That goes for every tool: no `Co-Authored-By: Claude`, Copilot, Codex, Cursor, Gemini or any other, and no "Generated with …" line. A check refuses pull requests that have one.

Most tools have a setting for it. In Claude Code, it is this in `~/.claude/settings.json`:

```json
{ "attribution": { "commit": "", "pr": "" } }
```

If a credit is in a commit already, remove it (`git commit --amend`, or `git rebase -i` for older ones) and force-push your branch.

## License

Tapedeck is under the [MIT License](LICENSE), and so is what you contribute. A new dependency needs a license that fits, see [Development](docs/development.md#licenses).
