# Architecture

One executable, `tokenometro`. Everything it keeps lives in one folder (`~/.local/share/tokenometro/`, or
`%LOCALAPPDATA%\tokenometro\` on Windows), except the name of its notifications in the registry of Windows, and
nothing leaves the machine except the update check and the price refresh.

## Flow

1. `ingest.rs`, `codex.rs`, `opencode.rs` (also Kilo Code) and `pi.rs` (also Command Code) read the logs of each
   agent into SQLite (`db.rs`), telling them apart by the `src` column. Only what is new since the last pass is read.
2. `data.rs` and `recs.rs` compute what the dashboard shows. Costs are computed inside SQLite with the
   expressions of `prices.rs`.
3. `server.rs` serves `assets/page.html` (embedded at build time) and its JSON API on 127.0.0.1.
   `background.rs` keeps ingesting and refreshing while it runs, and gives the system the notifications of `notices.rs`.

## Entry points

| Command | Module |
|---|---|
| `start` (SessionStart hook) | `start.rs` |
| `statusline` | `statusline.rs` |
| `install`, `uninstall` | `install.rs`, `settings.rs` |
| `report`, `digest` | `reports.rs` |
| `demo` | `demo.rs` |

## Things to keep in mind

- `usage.db` belongs to the user and survives updates: change the schema only with a migration in `db.rs`.
- `settings.json` belongs to Claude Code: every edit goes through `settings.rs`, which backs it up first.
- `pyfmt.rs` keeps the number and text formats of the earlier Python version, so stored values stay comparable.
- `prices.json` (repository root) is embedded at build time; the installed copy and `prices.local.json` override it.
