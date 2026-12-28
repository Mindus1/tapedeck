<!-- The title becomes the commit and the line in the changelog: "feat: …", "fix: …" (CONTRIBUTING.md lists the types). -->

## What and why

<!-- What changes for someone using Tapedeck, and why. Link the issue: "Closes #123". -->

## How it was checked

<!-- Keep what applies. CI runs all of it again. -->

- [ ] `cargo fmt`, `cargo clippy --all-targets`, `cargo test` (and `cargo test -- --ignored <name>` after changes to capture, finalize or `set_result`)
- [ ] `pnpm lint`, `pnpm typecheck`, `pnpm test`, and `pnpm test:e2e` for UI changes
- [ ] Looked at the changed pages in a browser, on a desktop and a phone width (screenshots below)
- [ ] New UI text goes through `t()`, with the German added
- [ ] README or `docs/` updated where behavior or setup changed

## Screenshots

<!-- For UI changes. -->
