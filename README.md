<h1 align="center"><img alt="Tokenometro" src="docs/banner.svg" width="880"></h1>

<p align="center">
  <b>See what your Claude Code, Codex, OpenCode, Kilo Code, Pi and Command Code sessions cost, where the tokens go, and what to change to spend less.</b><br>
  One executable · no dependencies · your data stays on your machine · English &amp; Spanish · light &amp; dark
</p>

<p align="center">
  <a href="https://github.com/Jaferdi/tokenometro/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Jaferdi/tokenometro?label=release&color=B4442F"></a>
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-3B55CF"></a>
  <img alt="Rust" src="https://img.shields.io/badge/built%20with-Rust-0A7A67">
  <img alt="No dependencies" src="https://img.shields.io/badge/dependencies-none-8A5C00">
  <img alt="Linux, macOS, WSL and Windows" src="https://img.shields.io/badge/runs%20on-Linux%20%C2%B7%20macOS%20%C2%B7%20WSL%20%C2%B7%20Windows-6D49D6">
</p>

<p align="center">
  <a href="https://github.com/Jaferdi/tokenometro/releases/latest"><b>Download</b></a> &nbsp;·&nbsp; <a href="#install">Install</a> &nbsp;·&nbsp; <a href="#what-you-get">What you get</a> &nbsp;·&nbsp; <a href="#privacy">Privacy</a> &nbsp;·&nbsp; <a href="README.es.md">Leer en español</a>
</p>

<p align="center">
  <img alt="Tokenometro: today's spend rolling up between the two gauges of the plan, open sessions with their context size, improvements and session details" src="docs/demo.gif" width="880">
</p>

## What you get

<table>
  <tr>
    <td width="50%" valign="top"><b>How much am I spending?</b><br>Today's spend on a rolling odometer, the month so far and where it ends at your current pace. An unusual day gets a warning that names the session behind it.</td>
    <td width="50%" valign="top"><b>Will my plan last?</b><br>Two gauges: how much of your Claude plan's 5-hour window and week is gone, when each one resets, and whether you'll run out first. The limits of your Codex plan too. And, if you want, a notification when it runs out and another when you can go on.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>What should I change?</b><br>A list built from <i>your</i> data and <i>your</i> settings: what to change, how much it weighs and a prompt ready to paste.</td>
    <td width="50%" valign="top"><b>Did it work?</b><br>What you have saved with each recommendation applied from the dashboard, and a before/after comparison around any date that says where the difference comes from.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>What did this task cost?</b><br>Cost per git branch. If the name carries a ticket, every repo you touched for it adds up into one task.</td>
    <td width="50%" valign="top"><b>Why was that session so expensive?</b><br>Input, output and cache apart, subagents, the biggest tool calls, and the cheapest model that would have done the job.</td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/recommendations-dark.png">
        <img alt="Recommended improvements, each with its amount and one action, and one of them open with its evidence and its prompt to copy" src="docs/recommendations-light.png">
      </picture>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/sessions-dark.png">
        <img alt="Costliest sessions with one expanded: cost by model, segments, tools, subagents and biggest calls" src="docs/sessions-light.png">
      </picture>
    </td>
  </tr>
</table>

<details>
<summary><b>Every part of the dashboard, in detail</b></summary>
<br>

| | |
|---|---|
| **Today and right now** | Today's spend on a rolling odometer, and every open session with its context size, running cost, compactions and the share of your plan it took. |
| **Your plan** | Beside today's spend, one gauge for the 5-hour window and one for the week: the % used, when it resets, the estimated ceiling in $ or €, and whether you'll run out before it resets at your current pace. If you also use Codex, the limits of its plan go below; filter by Codex and they take the gauges. |
| **Times the plan ran out** | Every window of your Claude or Codex plan that ran out in the period: what you had spent until then, how long was left until the reset, and which sessions and models spent it. |
| **Notifications** | Off until you turn them on in *Preferences*. With the dashboard closed, your system tells you when 10% of a window of your Claude or Codex plan is left (for Claude it has to [read the plan](#plan-usage-5-hours-and-week)), when it runs out, when you can go on, and what changed in the week when its summary is ready. Each thing, once. They come while Tokenometro is running, and it starts with Claude Code. |
| **Recommended improvements** | A list built from *your* data and *your* `settings.json`: what to change, how much it weighs, how to check it worked, and a ready-to-paste prompt for Claude. |
| **Estimated savings** | How much you have saved since you applied each recommendation from the dashboard, and which change it comes from. |
| **Sessions** | Cost per session split into input, output, cache reads and writes; the cheapest model that would have done the job; segments between compactions, subagents and the biggest tool calls. The search box finds them in the whole history by title, folder, branch or id. |
| **By branch / task** | Cost per git branch. If the branch name carries a ticket (`feature/7067`, `fix/ABC-123`), all the repos you touched for it add up into one task; if not, you still get cost per branch. Sessions opened in a folder that holds several repos take the branch from the git commands they ran (`switch`, `checkout -b`, `push`). |
| **By effort level** | Cost, turns and cost per 100 turns of each model at each effort level (`medium`, `high`, `max`…), to see what asking it to think harder costs. For Claude Code, Codex, OpenCode, Kilo Code and Pi. |
| **By where it was opened** | How much goes to sessions opened from the terminal, the desktop app, VS Code, scripts (`claude -p`, `codex exec`) or another program. For Claude Code and Codex. |
| **Month pace** | Under today's spend: this month so far, where it ends at the pace of the last 7 days, and last month. A chip warns about an unusual day (over twice your median day and your 90th percentile) and names the session behind it. |
| **Fixed cost per session** | What every session carries before you type anything: system prompt, built-in tools, each MCP server, skills, agents, your CLAUDE.md, the project's, rules, memory and what your hooks add. How much it cost in the period, and a card when an MCP server is loaded everywhere but hardly used, or when there are skills and agents you don't use. For Claude Code, Codex and Pi; OpenCode, Kilo Code and Command Code do not log what they load, so they only get the total. |
| **Weekly summary** | Every Monday a Markdown file in `~/.claude/reports/` with last week's spend against the week before, why it changed and in which folders, top sessions and tasks, fixed cost and recommendations that changed. |
| **Reports** | A monthly CSV per session or per client, to share or to bill a client, from the dashboard or the command line. |
| **Before / after** | Pick the date of a change (a new setting, a new habit) to see how much more or less you spend per day since then, and why: what part of the difference comes from the messages, the turns each one takes, the context, the cache, the length of the replies, the models or the subagents, and in which folders. If it has recently gone up by half or more, the page itself tells you at the top. |

</details>

The top bar picks the period, the client and, if you use more than one, the agent. The *Preferences* button next to them holds the currency (€ or $), the language (English or Spanish), the theme and the notifications. Changing the language also changes the currency (Spanish shows €, English shows $); you can still pick the other one by hand. Click a session for its details.

> Not affiliated with Anthropic. Claude and Claude Code are trademarks of Anthropic.

## Install

Needs nothing else: it is a single executable (no Python, no Node). Linux (x86_64, aarch64), macOS (Intel, Apple Silicon) and Windows (x86_64).

1. Download the archive for your system from the [latest release](https://github.com/Jaferdi/tokenometro/releases/latest) and check it against `SHA256SUMS`. With the [GitHub CLI](https://cli.github.com/) you can also check that this repository's release workflow built it: `gh attestation verify <file> --repo Jaferdi/tokenometro` (releases after 0.9.0).
2. Unpack it and run, from the unpacked folder:

```bash
./tokenometro install               # installs the hook and launches it (on Windows: .\tokenometro.exe install)
./tokenometro install --statusline  # also shows plan usage % in the statusLine
```

> [!TIP]
> **Want a look first?** `./tokenometro demo` opens the dashboard with a year of made-up sessions, without installing anything. It does not read or change your data, and it deletes everything when you stop it with Ctrl+C.

The installer:

1. Copies the executable and `prices.json` to `~/.local/share/tokenometro` (on Windows, `%LOCALAPPDATA%\tokenometro`).
2. Adds a `SessionStart` hook to `~/.claude/settings.json` that starts the dashboard when you open Claude Code. It backs up the file first: `settings.json.bak-tokenometro-<date>`.
3. Reads your history (the first run takes a while) and starts the server at http://127.0.0.1:7878.

The `tokenometro` command also does `open`, `restart`, `report`, `digest` and `uninstall` (`tokenometro help`).

The installer does not put `tokenometro` in your `PATH`: call it by its full path, `~/.local/share/tokenometro/tokenometro` (on Windows, `& "$env:LOCALAPPDATA\tokenometro\tokenometro.exe"` in PowerShell).

The dashboard only answers browsers that hold its key, because other accounts of the computer can reach `127.0.0.1` too. Open it once with `tokenometro open`; the bookmark works from then on in that browser.

**On Windows you can double-click `tokenometro.exe`**: it does the same as `install` (without `--statusline`), opens the dashboard in your browser and closes its own console. It only stays open if something fails.

**Coming from the Python version** (git clone, pipx or plugin): download the executable and run `tokenometro install`. It replaces the old hooks without duplicating them, stops the running Python server if it finds it on the port and reuses your `usage.db`. Then remove the old copy (`pipx uninstall tokenometro` or `/plugin uninstall tokenometro@tokenometro`).

**Windows SmartScreen and macOS Gatekeeper**: the executable is not code-signed. On Windows, if SmartScreen says *Windows protected your PC*, click **More info → Run anyway**. On macOS, after unpacking run `xattr -d com.apple.quarantine ./tokenometro` or, after the first blocked attempt, allow it in System Settings → Privacy & Security → Open Anyway. You can always check the download against `SHA256SUMS`.

**Updates**: the dashboard shows *vX.Y available* under the top bar when there is a new release. Download the new executable and run `tokenometro install` again. To hear about releases by email, *Watch → Custom → Releases* on GitHub.

To remove it: `tokenometro uninstall` (removes the hook, our statusLine and the name of the notifications in the Windows registry; data stays until you delete the folder).

## Privacy

- It only reads `~/.claude/projects/**/*.jsonl`, `~/.config/claude/projects` if it exists, or the folders in `CLAUDE_CONFIG_DIR` (comma-separated). For its recommendations it also reads `settings.json`, `CLAUDE.md` and what it imports, the hooks and agents of your plugins, and what else each plugin brings (only which files it has and the keys of its manifest). Inside WSL it also reads the Windows one (`C:\Users\<you>\.claude`) when a single Windows user has it. Plus, if present, the last reading of the sub-meter plugin.
- To know which repository each folder belongs to, it looks for `.git` in it and in the ones above; in a worktree it reads the line of that file that says where the repository is.
- If you also use Codex, it reads its sessions from `~/.codex/sessions` and `~/.codex/archived_sessions` (or `CODEX_HOME`; inside WSL also the Windows `.codex` under the same rule), the thread titles from `session_index.jsonl` and three top-level keys of `config.toml` (`model`, `model_reasoning_effort`, `model_auto_compact_token_limit`), never its tables.
- If you also use OpenCode, it reads its sessions from `opencode.db` and `opencode-*.db` in `~/.local/share/opencode` (or `XDG_DATA_HOME`, or the file in `OPENCODE_DB`; inside WSL also the Windows one under the same rule). It opens them read-only and only queries the session, message and part tables, never the ones with credentials nor `auth.json`. OpenCode versions that kept each session in JSON files are not read.
- If you also use Kilo Code, it reads its sessions from `kilo.db`, `kilo-*.db` and `opencode-*.db` in `~/.local/share/kilo` in the same way, with `KILO_DB` instead of `OPENCODE_DB`. What you did with its old extension is not counted, because Kilo Code moved those tasks without their tokens; what you add to them now is.
- If you also use Pi, it reads its sessions from `~/.pi/agent/sessions` (or `PI_CODING_AGENT_DIR`; inside WSL also the Windows one under the same rule) and from the folder set in `PI_CODING_AGENT_SESSION_DIR` or as `sessionDir` in its `settings.json`.
- If you also use Command Code, it reads its sessions from `~/.commandcode/projects` (inside WSL also the Windows one under the same rule).
- The agent filter shows the agents with sessions in the period, together or one at a time, each with its own improvement cards; `report --agent NAME` does the same in the CSV (`claude`, `codex`, `opencode`, `kilo`, `pi` or `commandcode`).
- It listens on `127.0.0.1`: the dashboard is not reachable from outside your machine.
- Your data never leaves your machine: everything stays in `~/.local/share/tokenometro/usage.db` (SQLite).
- The notifications go to your system, not to any service: with PowerShell on Windows and inside WSL, with `osascript` on macOS and with `notify-send` on Linux. Windows asks for a name to show them, and the first one writes it in the registry (`HKCU\Software\Classes\AppUserModelId\Tokenometro`).
- Its requests to the internet, both to GitHub and sending nothing of yours (GitHub sees your IP, as with any visit):
  - once a day it asks which release is the latest (`api.github.com/repos/Jaferdi/tokenometro/releases/latest`). Turn it off with `TOKENOMETRO_UPDATE_CHECK=0`;
  - only if you use a model that `prices.json` does not know, once a day it downloads [LiteLLM's public price list](https://github.com/BerriAI/litellm) and keeps the price of just those models, instead of valuing them at `_default`. Your `prices.json` always wins and the dashboard tells you which prices came from there. Turn it off with `TOKENOMETRO_PRICE_REFRESH=0`.
- "Biggest calls" masks anything that looks like a secret, but the dashboard does show parts of your commands and paths: check before sharing screenshots.

## What "$ eq." means

What those tokens would cost at API rates (`prices.json`). On a subscription you don't pay that, but it lets you compare sessions and see what weighs most. On the API it is roughly your bill: web searches, the US data-residency surcharge, the extra iterations of server-side tools (advisor, fallbacks), fast mode (twice the price), Batch, and Haiku 5.5 above 100K prompt tokens are not modelled. On Bedrock, Vertex or Foundry each provider sets its own prices: put yours in `prices.local.json`. A model without a price costs what its agent wrote down for each request, when it did (OpenCode, Kilo Code, Pi and Command Code do). A zero only counts if the model's name says it is free: agents also write it with a subscription or when they don't know the price. Calculations are done in dollars, the official rate, and converted to euros for display using the rate in `prices.json`.

## Recommended improvements: how they are built and how they evolve

Each card comes from a rule that crosses your data for the period with your actual configuration (`settings.json`, enabled hooks and plugins). It only shows up when the rule has something to say. Each card has:

- **Status**: *Pending* (not applied), *Applied · review* (applied but the data isn't improving), *Applied · working* (applied and it shows) or *Informational*.
- **Impact**: rough amount for the period and how it was calculated.
- **Metric and history**: every hour a daily snapshot of all cards is saved (`recs_hist`). That feeds the squares for the last 14 days, "pending since…" or "fine since…", and the trend versus 7 days ago. If a card changes while the dashboard is open, it flashes.
- **Before / after**: some rules compare against the cut-off date. Until there are 7 days since the cut-off the card shows "Under observation", because with fewer days the kind of task weighs more than the change.
- **Pauses**: the long-pauses card compares what share of your spend goes to pauses, not dollars per week (dollars mislead when total spend changes a lot). With the hook in place it counts as working a week later if pauses weigh less than half of what they weighed before, or under 1 % of your spend.
- **With what**: existing tools or settings that are worth it to fix it.
- **Apply**: when the fix is a single setting (`autoCompactWindow`, `CLAUDE_CODE_SUBAGENT_MODEL`, `promptCacheTtl`), the card has an *Apply* button. It saves a dated backup of `~/.claude/settings.json`, changes only that key and, from the next day on, shows the card's metric before and after. *Undo* puts back the previous value, unless you changed it by hand since.
- **Benchmark**: automatic for every applied card (it left *pending*, by hand or with *Apply*). It compares the card's impact (the money it says is being wasted) in the 14 days before the change against the days since, using the daily snapshots; the change day is the day it was applied or the first day it stopped being pending. Lower is better: after 7 days it reads *working* (down 25 % or more), *no clear change* or *not improving*; before that, *measuring*. The line appears on the card, in the improvements file and in the weekly digest. Nothing to check by hand.
- **Estimated savings**: the top of *Recommended improvements* adds up what the changes applied from the dashboard have saved. For each one the benchmark says is working, it is a seventh of the weekly drop times the days since the change, whatever period or client is picked. Changes still being measured add nothing, and the ones that made things worse are listed but not subtracted.
- **Autopilot (optional, off by default)**: turn it on with the switch beside the *Recommended improvements* heading, or `TOKENOMETRO_AUTO_APPLY=1` as the default until the switch is touched. It applies by itself the one-click fixes (`autoCompactWindow`, `CLAUDE_CODE_SUBAGENT_MODEL`, `promptCacheTtl`) once they pass the *Under study* filter, one at a time: nothing new while something was applied in the last 7 days. The benchmark decides: what improves is kept; what does not (*no clear change* or *not improving*) is undone and not tried again. Undoing one by hand is respected. Turn it off at any time; what it already applied stays until you undo it.
- **Only what holds up**: a finding is recommended once it shows up on 3 of the last 7 days and saves enough for *your* spend (1% of it a week, between 0.25 and 2 USD). Until then it waits under *Under study*, saying what it is missing. *Not for me* hides a card until its cost doubles; *Restore* brings it back.
- **Prompt**: the text to ask Claude to do it is saved to `~/.claude/reports/improvements-YYYY-MM-DD.md` (`mejoras-…` in Spanish) and copied with "Copy prompt".

Current rules: oversized context and compactions, resuming sessions after long pauses (rewrites the cache), subagents running on Opus, reading huge files, showing context in the status line (only if you don't already have a statusLine or a plugin showing it), model output (only above 25% of cost), cost-effective model, MCP servers loaded but barely used, skills and agents that are loaded but not used (Claude Code and Codex), the cache rebuilt without a pause (by cause: model switch, context trimmed near the limit, or no visible cause), huge tool outputs carried turn after turn, whether the 5-minute or the 1-hour cache pays off for how you pause (simulated on your own requests, can be applied with one click), a tool failing three or more times in a row, a global CLAUDE.md that is too heavy for something read on every turn, and the same big file read again in one session.

Plus a **dynamic scan**, not a fixed rule: slices of your own data (project, branch, client) whose cost per main turn stands out against the rest become cards, saying which cost component (cache writes, cache reads, output, uncached input) explains the gap and carrying the usual benchmark (last 7 days against the 21 before). Which slices show up depends on your data and changes as it changes; the card id is stable per slice, so the study filter, the history and *Not for me* work as with any other card.

Limits: these are heuristics over your logs. They can't tell whether a session really needed more context or a bigger model; they tell you where to look.

## Cost-effective model per session

For each session that used Opus, it looks at what the session did:

| If… | Suggests |
|---|---|
| no code edits, ≤ 10 turns and under $2 | Haiku |
| no code edits | Sonnet |
| 1 to 9 code files edited with fewer than 5 Bash errors | opusplan (Opus plans, Sonnet executes) |
| anything else | Opus was right |

Edits to documentation (`.md`, `.json`, `.yaml`…) don't count as code. The saving is an upper bound: the same tokens at the smaller model's price, although a smaller model may need more turns.

## Plan usage (5 hours and week)

Plan usage only exists on subscriptions (Pro, Max, Team…): the API has no 5-hour or weekly limits, so there are no gauges, only what was spent. The % is not in the logs. Claude Code receives it from Anthropic and only passes it to the statusLine and to plugins. Tokenometro reads it from:

1. **The [sub-meter](https://github.com/midudev/better-claude) plugin**, by Miguel Ángel Durán (midudev), if you have it: it saves its last reading in `~/.claude/plugins/store/sub-meter_*.json`.
2. **`tokenometro statusline`**, included here: it reads the JSON Claude Code sends to the statusLine (`rate_limits`) and saves it to `~/.local/share/tokenometro/plan.json`. Enable it with `tokenometro install --statusline`, or by hand in `~/.claude/settings.json`: `"statusLine": {"type": "command", "command": "\"$HOME/.local/share/tokenometro/tokenometro\" statusline"}`. If you already have a statusLine, chain it:

   ```
   "$HOME/.local/share/tokenometro/tokenometro" statusline --tee | <your current command>
   ```

   On Windows the program is at `%LOCALAPPDATA%\tokenometro\tokenometro.exe` and `plan.json` sits next to it. The installer prints the exact command when it finds another statusLine.

On its own, `tokenometro statusline` prints `5h 46%  week 20%`, and adds `· runs out 16:40` when, at the pace since the window opened, you would hit 100% before it resets (`TOKENOMETRO_LANG=es` prints it in Spanish).

It uses whichever reading is newer. With neither, the dashboard only shows what was spent in the last 5 hours and 7 days.

**When the plan runs out** there is nothing to set up: Claude Code writes down in the session every message it refuses because of the limit, with the window and when it resets. The gauge stays at 100% until then, and *Trends* lists every time it happened. Without a reading of the %, what you had spent the last times it ran out is shown next to what you have spent now, as a reference.

With two subscriptions on one computer the readings are not told apart: the % shown is the last one refreshed.

**Estimated ceiling**: each reading is stored together with the spend in that window. The ceiling is the median of *spent × 100 / %* (readings of at least 10%). It's approximate: the % includes what you use on claude.ai or on another machine, and Anthropic doesn't publish how each model is weighted.

**Codex** needs no setup: it writes the limits of its plan in its own sessions with every reply, and Tokenometro shows the last ones, whatever their length (5 hours and a week, or 30 days on the free plan). What you use on another computer shows up after your next message in Codex. With an API key there are no limits, only what was spent.

## Configuration

Everything lives in `~/.local/share/tokenometro/`. Restart after editing (see below).

### `clients.json`

Groups sessions by client based on the folder you worked in (the first matching path wins). It is optional and only you create it: copy `clients.example.json` to `clients.json` and edit it. Without it every session counts as «others». The client is assigned per session and month: a session that works in the folders of two clients counts in full for one of them.

- `clients`: name → list of path fragments.
- `cut` (optional): YYYY-MM-DD date of the change you want to measure in "Before / after". Defaults to 7 days ago.

### `prices.json`

Price per million tokens in dollars (official API rates) for current and previous models (Fable, Mythos, Opus, Sonnet and Haiku): input, output, cache read, and cache write at 5 minutes and 1 hour. The name is matched inside the model id and the longest match wins, so `claude-opus-5` isn't confused with `claude-opus-5-5`, and Bedrock or Vertex prefixes work. `_default` applies to models not in the list. Review it when Anthropic changes prices or releases models.

`prices.json` belongs to Tokenometro and is replaced on every update, so new models and price changes reach you. Put your own prices in `prices.local.json`, next to it: it always wins, field by field, so give only what differs:

```json
{"claude-opus-5-5": {"input": 4.5}, "_currency": {"eur_per_usd": 0.95}}
```

If you come from Python 0.7 or older and had edited `prices.json`, copy your changes to `prices.local.json` before installing: `prices.json` is replaced.

`_currency` controls euros:

```json
"_currency": {"default": "USD", "eur_per_usd": 0.91, "date": "2026-11-19"}
```

Update the rate by hand, in `prices.local.json`: Tokenometro does not fetch exchange rates.

### Environment variables

| Variable | Purpose | Default |
|---|---|---|
| `TOKENOMETRO_PORT` | Dashboard port | 7878 |
| `TOKENOMETRO_COST_WARN` | Warn when a session goes over this amount (in $) | 50 |
| `TOKENOMETRO_CUT` | "Before / after" cut-off date | the one in `clients.json` or 7 days ago |
| `TOKENOMETRO_CURRENCY` | Default `EUR` or `USD` | the one in `prices.json` |
| `TOKENOMETRO_LANG` | Default `en` or `es` | `en` |
| `TOKENOMETRO_UPDATE_CHECK` | `0` to never check GitHub for a new version | `1` |
| `TOKENOMETRO_PRICE_REFRESH` | `0` to never take a missing model's price from LiteLLM | `1` |
| `TOKENOMETRO_AUTO_APPLY` | `1` to start with the autopilot on, until its switch is touched | `0` |
| `TOKENOMETRO_NO_START` | `1` so the installer doesn't start it | |

`install` keeps `TOKENOMETRO_UPDATE_CHECK`, `_PRICE_REFRESH`, `_COST_WARN`, `_LANG` and `_CUT` in `options.json` in the data folder, so they outlast the session that set them. Keep that folder on a local disk: the database cannot be shared between computers. On Linux and macOS set `HTTPS_PROXY` if you need a proxy.

## Command line

```bash
tokenometro serve      # server in the foreground
tokenometro start      # server in the background (what the hook runs)
tokenometro ingest     # read new logs and print a summary
tokenometro report 2026-11 --by client --cur EUR   # monthly CSV to stdout
tokenometro digest 2026-11-17   # weekly summary of the week holding that day
```

`report` takes `[YYYY-MM]` (this month by default), `--by session|client`, `--client NAME`, `--cur USD|EUR` and `--json` (the same rows as JSON, for scripts). The same CSV is in the dashboard, under *Breakdown → By client*. `digest` prints the Markdown summary of a week (Monday to Sunday; last week by default), or JSON with `--json`. The server also writes last week's one by itself, once, as `~/.claude/reports/tokenometro-week-YYYY-Www.md` (`tokenometro-semana-…` in Spanish).

Restart the server (it only stops it if it is Tokenometro):

```bash
tokenometro restart
```

## Troubleshooting

- **The dashboard doesn't open.** It starts with each Claude Code session; to start it by hand: `tokenometro start`. If it still doesn't answer, look at `tracker.log` in the same folder. If another program uses port 7878, set `TOKENOMETRO_PORT` and reinstall.
- **There are no plan gauges ("No plan reading: only what was spent").** They need a reading of plan usage: enable `tokenometro statusline` (see [Plan usage](#plan-usage-5-hours-and-week)) and send one message in Claude Code.
- **"N model(s) without a price".** A model in your logs is not in `prices.json`, so it is valued at `_default`. Add it to `prices.local.json` and restart.
- **"N file(s) could not be ingested" / `ingest error:` in `tracker.log`.** The database rejected a transcript; the panel shows a red notice with the first file and the error. Nothing is lost: those files are retried on every refresh and their data is missing from the dashboard until it works. The usual cause is a `usage.db` written by another version of Tokenometro: update to the newest version, or rename `usage.db` to rebuild it from your logs. Only the sessions whose logs are still on disk come back (Claude Code deletes old ones); the history of the cards, what you applied or dismissed and the plan readings are lost, so keep the renamed file.
- **The numbers don't match my bill.** On a subscription you pay the plan, not these amounts; on the API, see [what "$ eq." means](#what--eq-means).
- **I edited `clients.json` or `prices.local.json` and nothing changed.** Restart: `tokenometro restart`.

## Files

| File | What it is |
|---|---|
| `tokenometro` | The executable: reader, database, rules, dashboard, hook and statusLine |
| `prices.json` | Prices per model (`prices.local.json` overrides them) |
| `usage.db` | Data. Deleting it loses whatever is no longer in the logs, plus the card and plan history |
| `plan.json` | Last plan reading from `tokenometro statusline` |
| `tracker.log` | Server log |

## License

MIT. See [LICENSE](LICENSE). To contribute, see [CONTRIBUTING.md](CONTRIBUTING.md).
