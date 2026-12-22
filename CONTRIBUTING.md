# Contributing

## Branches

- `main`: released versions. It only receives merges from `develop` when cutting a release, each one tagged (`v0.1.0`, `v0.2.0`…).
- `develop`: integration. Finished work lands here.
- `feature/<topic>`, `fix/<topic>`, `docs/<topic>`: one branch per change, created from `develop`.

Neither `main` nor `develop` accept direct pushes: everything goes through a pull request.

## Workflow

1. `git switch develop && git pull`
2. `git switch -c feature/<topic>`
3. Small commits, in English, saying what changes and why.
4. Before opening the PR, from `rust/`:
   ```bash
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   ```
   Check the dashboard loads with no errors in the browser console, in both languages and both themes. CI runs the same checks on Linux, macOS and Windows, plus an install smoke test in a throwaway HOME and a check that `prices.json` is valid.
5. Pull request to `develop` with what changes, how it was tested and, if it touches the dashboard, a screenshot without personal data.

## Releases

When `develop` is stable: pull request from `develop` to `main`, merge, and tag `vX.Y.Z`. The release workflow builds the five executables, writes `SHA256SUMS` and opens a draft release; read the notes and publish the draft. The tag must match `version` in `rust/Cargo.toml`.

## Prices

If you change `prices.json`, link the official pricing page you used in the PR (Anthropic for Claude, OpenAI for Codex). Do not add a model whose name is contained in another one with a different price (`gpt-5.5` would also price `gpt-5.5-pro`).

## Translations

Dashboard texts live in the `I18N` dictionary inside `rust/assets/page.html` (`en` and `es`), and server-side texts use `tr(app, "en", "es")` in the Rust sources. Add both languages in the same change.
