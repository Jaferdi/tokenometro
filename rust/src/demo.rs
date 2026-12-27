//! `tokenometro demo`: the dashboard with a year of made-up sessions. Everything lives in a temporary
//! folder with a fake home, and a child process serves it, so neither ~/.claude nor the real database
//! is touched.
use crate::config::{App, Ctx, ALL};
use crate::db;
use crate::db::SqlArg as Sql;
use crate::paths;
use crate::timeutil::{add_days, today_local};
use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration as Wait;

pub const SEED: u64 = 7;
const DAYS: i64 = 365;
/// The last days are busy; the older ones only feed the views that look back a year.
const BUSY_DAYS: i64 = 30;
/// Days ago when the agents used the least have a session for sure: the page opens on the last 7 days and only offers
/// the agents with something in them.
const SURE_DAY: i64 = 2;
/// Days ago when the 5 hours of the plan ran out.
const REFUSED_DAYS: [i64; 3] = [3, 8, 17];
const COMPACT_AT: i64 = 300_000;
/// The compaction limit is the recommendation the demo already applied, so there are savings to show.
const APPLIED: &str = "ctx";
const APPLIED_DAYS: i64 = 20;
/// What it wasted every 7 days before that, in dollars.
const WASTED_BEFORE: f64 = 6.0;
const COMPACTIONS_BEFORE: f64 = 2.0;
const PREFIX: &str = "tokenometro-demo-";
/// Command the child runs. It is not in the help and refuses to run outside a demo.
pub const CHILD: &str = "demo-serve";

const OPUS: &str = "claude-opus-5-5";
const SONNET: &str = "claude-sonnet-5-5";
const HAIKU: &str = "claude-haiku-5-5";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    Docs,
    Chat,
}

/// Where the sessions of Claude Code are opened from, and how hard their model thinks: the more, the longer it writes.
const ORIGINS: [&str; 5] = ["cli", "cli", "claude-vscode", "claude-desktop", "sdk-cli"];
const EFFORTS: [(&str, i64); 4] = [("medium", 2), ("medium", 2), ("high", 3), ("xhigh", 4)];

const PROJECTS: [(&str, u64, &str, Kind); 5] = [
    ("/home/demo/code/acme/checkout-api", 5, OPUS, Kind::Code),
    ("/home/demo/code/acme/web-store", 4, OPUS, Kind::Code),
    (
        "/home/demo/code/blue-harbor/mobile-app",
        3,
        SONNET,
        Kind::Code,
    ),
    ("/home/demo/code/blue-harbor/docs", 2, OPUS, Kind::Docs),
    ("/home/demo/notes", 1, HAIKU, Kind::Chat),
];

const FILES: [&str; 7] = [
    "src/orders/service.ts",
    "src/payments/stripe.ts",
    "src/cart/totals.ts",
    "src/auth/oauth.ts",
    "tests/payments.spec.ts",
    "src/search/index.ts",
    "app/screens/Settings.tsx",
];
const DOC_FILES: [&str; 2] = ["docs/api.md", "README.md"];
const COMMANDS: [&str; 8] = [
    "npm test",
    "npm run lint",
    "git status",
    "git diff --stat",
    "npm run build",
    "pytest -q",
    "docker compose up -d db",
    "npx tsc --noEmit",
];
const PROMPTS: [&str; 7] = [
    "Let's continue",
    "Can you check the failing test?",
    "Now add tests for it",
    "Why is this slow?",
    "Ship it",
    "Explain this function",
    "Tidy this up",
];
const AGENTS: [(&str, &str); 6] = [
    ("Explore", "Find where orders are created"),
    ("Explore", "Map the payment flow"),
    ("test-writer", "Check test coverage of cart"),
    ("Plan", "Plan the OAuth migration"),
    ("Explore", "List endpoints without auth"),
    ("general-purpose", "Compare caching libraries"),
];

/// Skills and agents on offer in every session, with the size of their descriptions. Of all of them only
/// the agent that writes tests is ever used.
const SKILLS: [(&str, usize); 10] = [
    ("release-notes", 720),
    ("brand-voice", 1_060),
    ("db-migrations", 940),
    ("load-testing", 860),
    ("pdf-report", 1_180),
    ("incident-report", 790),
    ("design-review", 1_100),
    ("translate-docs", 640),
    ("ab-tests", 880),
    ("legal-check", 970),
];
const OWN_AGENTS: [(&str, usize); 3] = [
    ("test-writer", 620),
    ("security-auditor", 1_240),
    ("accessibility-checker", 930),
];
const OTHER_SKILLS: [(&str, usize); 3] =
    [("commit", 260), ("release-notes", 640), ("pdf-report", 900)];

fn on_offer(list: &[(&str, usize)]) -> Vec<String> {
    let line = |(name, size): &(&str, usize)| format!("- {name}: {}", "x".repeat(*size));
    list.iter().map(line).collect()
}

impl Kind {
    fn titles(self) -> &'static [&'static str] {
        match self {
            Kind::Code => &[
                "Fix flaky payment tests",
                "Add refund endpoint",
                "Migrate auth to OAuth",
                "Speed up product search",
                "Cart totals rounding bug",
                "Refactor order service",
                "Dark mode for settings",
                "Upgrade framework",
                "Push notifications",
                "Offline cache for catalogue",
                "Rate limiting middleware",
                "CSV export of orders",
            ],
            Kind::Docs => &[
                "Write API reference",
                "Release notes 2.4",
                "Onboarding guide",
                "Review README",
            ],
            Kind::Chat => &[
                "Plan the week",
                "Summarise meeting notes",
                "Compare hosting options",
            ],
        }
    }

    fn branches(self) -> &'static [&'static str] {
        match self {
            Kind::Code => &[
                "feature/PAY-142-refunds",
                "feature/PAY-157-oauth",
                "fix/1287-cart-rounding",
                "feature/search-speed",
                "main",
                "feature/PAY-160-rate-limit",
            ],
            Kind::Docs => &["docs/release-2.4", "main"],
            Kind::Chat => &[],
        }
    }

    fn tools(self) -> &'static [&'static str] {
        match self {
            Kind::Code => &["Read", "Read", "Edit", "Bash", "Bash", "Grep"],
            Kind::Docs => &["Read", "Edit", "Grep", "WebSearch"],
            Kind::Chat => &[],
        }
    }
}

const CODEX_MODELS: [&str; 3] = ["gpt-5.6-terra", "gpt-5.6-terra", "gpt-5.6-luna"];
const CODEX_REVIEWER: &str = "gpt-5.4-mini";
const CODEX_TITLES: [&str; 6] = [
    "Fix flaky payment test",
    "Speed up product search",
    "Review the login flow",
    "Move cart totals to cents",
    "Upgrade the test runner",
    "Clean up order service",
];

/// Models that others would call through OpenCode and the like: one of each provider with a published price.
const OPENCODE_MODELS: [(&str, &str); 3] = [
    ("anthropic", "claude-sonnet-5-5"),
    ("anthropic", "claude-haiku-5-5"),
    ("openai", "gpt-5.6-terra"),
];
const OPENCODE_TITLES: [&str; 5] = [
    "Add dark mode to settings",
    "Trace the slow startup",
    "Write the migration notes",
    "Split the billing module",
    "Fix the date picker",
];

/// xorshift64: the same seed gives the same year on every system.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Both ends included.
    fn int(&mut self, a: i64, b: i64) -> i64 {
        a + ((self.next() >> 16) % (b - a + 1) as u64) as i64
    }

    fn chance(&mut self, percent: i64) -> bool {
        self.int(0, 99) < percent
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.int(0, of.len() as i64 - 1) as usize]
    }

    fn sid(&mut self) -> String {
        let (a, b) = (self.next(), self.next());
        format!(
            "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
            a >> 32,
            (a >> 16) & 0xffff,
            a & 0xfff,
            b >> 52,
            b & 0xffff_ffff_ffff
        )
    }
}

/// One of a list for each session, without using up the generator: the rest of the demo does not change with it.
fn of_session<T: Copy>(sid: &str, of: &[T]) -> T {
    of[sid.bytes().map(usize::from).sum::<usize>() % of.len()]
}

fn iso(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

#[derive(Default)]
struct Options {
    title: Option<&'static str>,
    pause_at: Option<i64>,
    subagent: Option<&'static str>,
    huge_read: bool,
    /// Ends with a message refused because the plan ran out.
    refused: bool,
}

/// Lines with their time, so what would fall in the future can be left out.
type Lines = Vec<(DateTime<Utc>, Value)>;

struct Session<'a> {
    rnd: &'a mut Rng,
    sid: String,
    cwd: &'static str,
    model: &'static str,
    kind: Kind,
    branch: Option<&'static str>,
    t: DateTime<Utc>,
    turns: i64,
    ctx: i64,
    n: u32,
    /// Longest tool result written to disk: a year of full-size ones would make the start slow.
    text_cap: i64,
}

impl<'a> Session<'a> {
    fn new(
        rnd: &'a mut Rng,
        cwd: &'static str,
        model: &'static str,
        kind: Kind,
        t: DateTime<Utc>,
        turns: i64,
    ) -> Self {
        let sid = rnd.sid();
        let branch = match kind.branches() {
            [] => None,
            b => Some(rnd.pick(b)),
        };
        Session {
            rnd,
            sid,
            cwd,
            model,
            kind,
            branch,
            t,
            turns,
            ctx: 18_000,
            n: 0,
            text_cap: i64::MAX,
        }
    }

    fn id(&mut self, prefix: &str) -> String {
        self.n += 1;
        format!("{}_{}{:05}", prefix, &self.sid[..8], self.n)
    }

    fn tick(&mut self, a: i64, b: i64) {
        self.t += Duration::seconds(self.rnd.int(a, b));
    }

    /// The api-request-shape record Claude Code logs: system prompt and tool definitions, no conversation.
    fn shape(&mut self) -> Value {
        let tool = |name: String, size: usize| json!({"name": name, "description": "x".repeat(size), "input_schema": {"type": "object"}});
        let mut tools: Vec<Value> = [
            "Bash", "Read", "Edit", "Write", "Grep", "Glob", "Agent", "WebFetch",
        ]
        .iter()
        .map(|n| tool(n.to_string(), 2_200))
        .collect();
        // most sessions load a docs MCP server they rarely use
        if self.rnd.chance(70) {
            tools.extend(
                ["search", "fetch", "list", "outline"]
                    .iter()
                    .map(|n| tool(format!("mcp__docs-search__{}", n), 3_500)),
            );
        }
        for n in ["events", "create"] {
            let mut t = tool(format!("mcp__calendar__{}", n), 50);
            t["defer_loading"] = json!(true);
            tools.push(t);
        }
        json!({"type": "api-request-shape", "sessionId": self.sid, "timestamp": iso(self.t), "version": "2.1.0",
               "shapeHash": &self.sid[..12],
               "shape": {"system": [{"type": "text", "text": "x".repeat(6_000)}], "tools": tools}})
    }

    /// The lists and instructions Claude Code logs before the first message.
    fn startup(&mut self) -> Lines {
        let names = |list: &[(&'static str, usize)]| list.iter().map(|x| x.0).collect::<Vec<_>>();
        let file = |kind: &str, size: usize| json!({"type": kind, "content": "x".repeat(size)});
        [
            json!({"type": "skill_listing", "content": on_offer(&SKILLS).join("\n"), "names": names(&SKILLS)}),
            json!({"type": "agent_listing_delta", "addedTypes": names(&OWN_AGENTS), "addedLines": on_offer(&OWN_AGENTS)}),
            json!({"type": "instructions", "files": [file("User", 1_400), file("Project", 1_000), file("AutoMem", 500)]}),
        ]
        .into_iter()
        .map(|a| self.record("attachment", json!({"attachment": a})))
        .collect()
    }

    fn record(&mut self, typ: &str, extra: Value) -> (DateTime<Utc>, Value) {
        let mut d = json!({"type": typ, "sessionId": self.sid, "cwd": self.cwd, "timestamp": iso(self.t), "uuid": self.id("u"),
            "entrypoint": of_session(&self.sid[..8], &ORIGINS)});
        if let Some(b) = self.branch {
            d["gitBranch"] = json!(b);
        }
        if let (Some(d), Value::Object(extra)) = (d.as_object_mut(), extra) {
            d.extend(extra);
        }
        (self.t, d)
    }

    fn assistant(
        &mut self,
        tools: Vec<Value>,
        side: Option<(&str, &str)>,
    ) -> (DateTime<Utc>, Value) {
        let fresh = self.rnd.int(600, 5_000);
        let written = self.rnd.int(1_500, 9_000);
        let content = if tools.is_empty() {
            json!([{"type": "text", "text": "Done."}])
        } else {
            Value::Array(tools)
        };
        let (effort, length) = of_session(&self.sid[24..], &EFFORTS);
        let mut extra = json!({"effort": effort, "message": {
            "id": self.id("msg"),
            "model": side.map_or(self.model, |(model, _)| model),
            "usage": {
                "input_tokens": self.rnd.int(3, 40),
                "cache_read_input_tokens": self.ctx,
                "cache_creation_input_tokens": written,
                "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": written},
                "output_tokens": self.rnd.int(250, 2_400) * length / 2,
            },
            "content": content,
        }});
        if let Some((_, agent)) = side {
            extra["isSidechain"] = json!(true);
            extra["agentId"] = json!(agent);
        }
        self.ctx += fresh + written / 3;
        self.record("assistant", extra)
    }

    fn tool_use(&mut self, name: &str, input: Value) -> Value {
        json!({"type": "tool_use", "id": self.id("toolu"), "name": name, "input": input})
    }

    fn any_tool(&mut self) -> Value {
        let name = self.rnd.pick(self.kind.tools());
        let file = if self.kind == Kind::Docs {
            self.rnd.pick(&DOC_FILES)
        } else {
            self.rnd.pick(&FILES)
        };
        let input = match name {
            "Bash" => json!({"command": self.rnd.pick(&COMMANDS)}),
            "Grep" => json!({"pattern": "TODO", "path": self.cwd}),
            "WebSearch" => json!({"query": format!("best practices {}", file)}),
            _ => json!({"file_path": format!("{}/{}", self.cwd, file)}),
        };
        self.tool_use(name, input)
    }

    /// The session's lines and, if it used a subagent, its id and lines.
    fn build(&mut self, mut o: Options) -> (Lines, Option<(String, Lines)>) {
        let title = match o.title {
            Some(t) => t,
            None => self.rnd.pick(self.kind.titles()),
        };
        let mut out = vec![(
            self.t,
            json!({"type": "custom-title", "sessionId": self.sid, "customTitle": title}),
        )];
        let shape = self.shape();
        out.push((self.t, shape));
        out.extend(self.startup());
        let mut agent = None;
        for turn in 0..self.turns {
            if o.pause_at == Some(turn) {
                // resumed later: the cache has to be written again
                self.t += Duration::hours(self.rnd.int(3, 9));
            }
            let prompt = self.rnd.pick(&PROMPTS);
            out.push(self.record(
                "user",
                json!({"message": {"role": "user", "content": prompt}}),
            ));
            self.tick(2, 6);
            for _ in 0..self.rnd.int(1, 5) {
                let tool = (self.kind != Kind::Chat).then(|| self.any_tool());
                out.push(self.assistant(tool.iter().cloned().collect(), None));
                self.tick(4, 50);
                if let Some(tool) = tool {
                    let mut size = self.rnd.int(400, 9_000);
                    if o.huge_read && tool["name"] == "Read" && turn >= 1 {
                        size = 240_000;
                        o.huge_read = false;
                    }
                    let failed = tool["name"] == "Bash" && self.rnd.chance(12);
                    let text = "x".repeat(size.min(self.text_cap) as usize);
                    out.push(self.record(
                        "user",
                        json!({"message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": tool["id"], "is_error": failed,
                         "content": [{"type": "text", "text": text}]}]}}),
                    ));
                    self.ctx += size / 4;
                    self.tick(1, 20);
                }
                if self.ctx > COMPACT_AT {
                    out.push(self.record(
                        "system",
                        json!({"subtype": "compact_boundary", "content": "Conversation compacted"}),
                    ));
                    self.ctx = self.rnd.int(25_000, 45_000);
                }
            }
            if let (Some(model), true) = (o.subagent, turn == self.turns / 2) {
                let aid = format!("a{}", self.sid[..12].replace('-', ""));
                let mut lines = Vec::new();
                for _ in 0..self.rnd.int(6, 14) {
                    let tool =
                        self.tool_use("Grep", json!({"pattern": "export", "path": self.cwd}));
                    lines.push(self.assistant(vec![tool], Some((model, &aid))));
                    self.tick(2, 12);
                }
                agent = Some((aid, lines));
            }
            self.tick(30, 240);
        }
        if o.refused {
            let prompt = self.rnd.pick(&PROMPTS);
            out.push(self.record(
                "user",
                json!({"message": {"role": "user", "content": prompt}}),
            ));
            self.tick(1, 3);
            let reset = self.t + Duration::minutes(self.rnd.int(20, 110));
            let id = self.id("msg");
            out.push(self.record(
                "assistant",
                json!({"isApiErrorMessage": true, "error": "rate_limit",
                    "quotaLimits": {"status": "rejected", "resetsAt": reset.timestamp(), "rateLimitType": "five_hour"},
                    "message": {"id": id, "model": "<synthetic>", "usage": {"input_tokens": 0, "output_tokens": 0},
                        "content": [{"type": "text", "text": "You've hit your 5-hour limit"}]}}),
            ));
        }
        (out, agent)
    }
}

fn write_lines(path: &Path, lines: &Lines, until: DateTime<Utc>) -> std::io::Result<()> {
    let mut f = BufWriter::new(fs::File::create(path)?);
    for (_, line) in lines.iter().filter(|(t, _)| *t <= until) {
        serde_json::to_writer(&mut f, line)?;
        f.write_all(b"\n")?;
    }
    f.flush()
}

/// Writes a year of made-up sessions under `home` the way each agent would, and returns how many. Same seed and same
/// `now`, same files.
pub fn generate(home: &Path, seed: u64, now: DateTime<Utc>) -> std::io::Result<usize> {
    // xorshift gets stuck at 0
    let mut rnd = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1));
    let root = home.join(".claude").join("projects");
    // nothing may look as if it happened after opening the demo
    let until = now - Duration::minutes(2);
    let mut total = 0;

    let mut save = |s: &mut Session, o: Options| -> std::io::Result<()> {
        let (lines, agent) = s.build(o);
        let dir = root.join(s.cwd.replace('/', "-"));
        fs::create_dir_all(&dir)?;
        write_lines(&dir.join(format!("{}.jsonl", s.sid)), &lines, until)?;
        if let Some((aid, lines)) = agent.filter(|(_, l)| l[0].0 <= until) {
            let dir = dir.join(&s.sid).join("subagents");
            fs::create_dir_all(&dir)?;
            write_lines(&dir.join(format!("agent-{}.jsonl", aid)), &lines, until)?;
            let (kind, description) = s.rnd.pick(&AGENTS);
            fs::write(
                dir.join(format!("agent-{}.meta.json", aid)),
                json!({"agentType": kind, "description": description}).to_string(),
            )?;
        }
        total += 1;
        Ok(())
    };

    for ago in (0..DAYS).rev() {
        let day = now - Duration::days(ago);
        let light = ago > BUSY_DAYS;
        let weekend = day.weekday().num_days_from_monday() >= 5;
        let empty = match (weekend, light) {
            (true, _) => 70,
            (false, true) => 25,
            (false, false) => 0,
        };
        let sessions = if rnd.chance(empty) {
            0
        } else if light {
            rnd.int(1, 3)
        } else {
            rnd.int(2, 6)
        };
        for _ in 0..sessions {
            let mut at = rnd.int(1, PROJECTS.iter().map(|p| p.1 as i64).sum());
            let (cwd, _, mut model, kind) = *PROJECTS
                .iter()
                .find(|p| {
                    at -= p.1 as i64;
                    at <= 0
                })
                .unwrap_or(&PROJECTS[0]);
            if kind == Kind::Code && model == OPUS && rnd.chance(25) {
                model = SONNET;
            }
            let (hour, minute) = (rnd.int(8, 18) as u32, rnd.int(0, 59) as u32);
            let mut start = day
                .with_hour(hour)
                .and_then(|d| d.with_minute(minute))
                .unwrap_or(day);
            if start > now - Duration::minutes(50) {
                start = now - Duration::minutes(rnd.int(50, 240));
            }
            let mut turns = match kind {
                Kind::Code => rnd.int(6, 28),
                Kind::Docs => rnd.int(4, 12),
                Kind::Chat => rnd.int(2, 6),
            };
            if light {
                turns = (turns / 2).max(2);
            }
            let o = Options {
                title: None,
                pause_at: (turns > 4 && rnd.chance(20)).then(|| rnd.int(2, turns - 1)),
                subagent: rnd.chance(35).then(|| rnd.pick(&[OPUS, SONNET, HAIKU])),
                huge_read: !light && rnd.chance(10),
                refused: false,
            };
            let mut s = Session::new(&mut rnd, cwd, model, kind, start, turns);
            if light {
                s.text_cap = 200;
            }
            save(&mut s, o)?;
        }
    }
    // afternoons with several sessions at once, until the last one is refused; the rest does not depend on them
    let mut own = Rng(rnd.0 ^ SEED);
    for ago in REFUSED_DAYS {
        let day = now - Duration::days(ago);
        for (cwd, turns, refused) in [
            (PROJECTS[1].0, 30, false),
            (PROJECTS[0].0, 40, false),
            (PROJECTS[0].0, 50, true),
        ] {
            let start = day.with_hour(13).unwrap_or(day);
            let mut s = Session::new(&mut own, cwd, OPUS, Kind::Code, start, turns);
            save(
                &mut s,
                Options {
                    refused,
                    ..Options::default()
                },
            )?;
        }
    }
    // two sessions still open, so "Right now" has something to show
    for (cwd, model, ago, title) in [
        (PROJECTS[0].0, OPUS, 95, "Add refund endpoint"),
        (PROJECTS[2].0, SONNET, 40, "Offline cache for catalogue"),
    ] {
        let start = now - Duration::minutes(ago);
        let mut s = Session::new(&mut rnd, cwd, model, Kind::Code, start, 40);
        save(
            &mut s,
            Options {
                title: Some(title),
                ..Options::default()
            },
        )?;
    }
    // last, so that the Claude Code part does not depend on them
    total += generate_codex(home, &mut rnd, now)?;
    for (name, days) in [("opencode", (15, 40)), ("kilo", (5, 15))] {
        total +=
            generate_opencode(home, name, days, &mut rnd, now).map_err(std::io::Error::other)?;
    }
    for src in ["pi", "commandcode"] {
        total += generate_pi(home, src, &mut rnd, now)?;
    }
    Ok(total)
}

fn rollout_line(at: DateTime<Utc>, kind: &str, payload: Value) -> (DateTime<Utc>, Value) {
    (
        at,
        json!({"timestamp": iso(at), "type": kind, "payload": payload}),
    )
}

/// The limits Codex writes after a turn: 5 hours since the thread started, and a week that resets in 31 hours.
fn codex_limits(at: DateTime<Utc>, start: DateTime<Utc>, now: DateTime<Utc>) -> Value {
    let mut week = now + Duration::hours(31);
    while week - Duration::days(7) > at {
        week -= Duration::days(7);
    }
    let gone = (at - (week - Duration::days(7))).num_hours() * 2 / 5;
    let window = |pct: i64, minutes: i64, reset: DateTime<Utc>| json!({"used_percent": pct, "window_minutes": minutes, "resets_at": reset.timestamp()});
    json!({"limit_id": "codex", "plan_type": "plus", "secondary": window(gone, 10_080, week),
        "primary": window(((at - start).num_minutes() / 2 + 3).min(100), 300, start + Duration::hours(5))})
}

/// One Codex thread. With `parent`, the automatic review Codex opens on that thread.
fn rollout(
    rnd: &mut Rng,
    sid: &str,
    parent: Option<&str>,
    (cwd, model): (&str, &str),
    (start, now): (DateTime<Utc>, DateTime<Utc>),
    turns: i64,
) -> Lines {
    let mut at = start;
    let session = parent.unwrap_or(sid);
    let origin = of_session(session, &["codex_cli_rs", "codex_cli_rs", "codex_vscode"]);
    let (effort, length) = of_session(sid, &EFFORTS);
    let mut meta = json!({"id": sid, "session_id": session, "cwd": cwd, "originator": origin, "git": {"branch": "main"}});
    if let Some(p) = parent {
        meta["parent_thread_id"] = json!(p);
        meta["thread_source"] = json!("guardian_review");
    }
    meta["base_instructions"] = json!({"text": "x".repeat(18_000)});
    let block = |tag: &str, text: String| {
        let content = json!([{"type": "input_text", "text": format!("<{tag}>{text}</{tag}>")}]);
        json!({"type": "message", "role": "developer", "content": content})
    };
    let tool = |name: &str, size: usize| json!({"name": name, "description": "x".repeat(size)});
    let skills = format!(
        "\n### Available skills\n{}\n",
        on_offer(&OTHER_SKILLS).join("\n")
    );
    let mut lines = vec![
        rollout_line(at, "session_meta", meta),
        rollout_line(
            at,
            "response_item",
            json!({"type": "additional_tools", "tools": [tool("exec", 10_000), tool("mcp__browser__open", 2_600)]}),
        ),
        rollout_line(
            at,
            "response_item",
            block("permissions instructions", "x".repeat(1_300)),
        ),
        rollout_line(at, "response_item", block("skills_instructions", skills)),
    ];
    let (mut context, mut cached) = (rnd.int(9_000, 14_000), 0);
    for n in 0..turns {
        let turn = format!("{sid}-{n}");
        at += Duration::seconds(rnd.int(20, 150));
        lines.push(rollout_line(
            at,
            "turn_context",
            json!({"turn_id": turn, "cwd": cwd, "model": model, "effort": effort}),
        ));
        if parent.is_none() {
            lines.push(rollout_line(
                at,
                "response_item",
                json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": rnd.pick(&PROMPTS)}]}),
            ));
        }
        for step in 0..rnd.int(1, 4) {
            at += Duration::seconds(rnd.int(4, 25));
            let out = rnd.int(150, 1_400) * length / 2;
            lines.push(rollout_line(
                at,
                "token_usage_record",
                json!({"thread_id": sid, "session_id": session, "turn_id": turn, "response_id": format!("resp_{turn}-{step}"),
                    "usage": {"input_tokens": context, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
                        "output_tokens": out, "reasoning_output_tokens": out * rnd.int(20, 60) / 100, "total_tokens": context + out}}),
            ));
            let call = format!("call_{turn}-{step}");
            let chars = if rnd.chance(4) {
                rnd.int(24_000, 40_000)
            } else {
                rnd.int(200, 5_000)
            };
            lines.push(rollout_line(
                at,
                "response_item",
                json!({"type": "custom_tool_call", "call_id": call, "name": "exec", "input": rnd.pick(&COMMANDS)}),
            ));
            lines.push(rollout_line(
                at + Duration::seconds(2),
                "response_item",
                json!({"type": "custom_tool_call_output", "call_id": call, "output": "x".repeat(chars as usize)}),
            ));
            cached = context;
            context += out + chars / 4;
        }
        lines.push(rollout_line(
            at,
            "event_msg",
            json!({"type": "token_count", "info": null, "rate_limits": codex_limits(at, start, now)}),
        ));
    }
    lines
}

/// The same year for Codex, on fewer days, and returns how many sessions.
fn generate_codex(home: &Path, rnd: &mut Rng, now: DateTime<Utc>) -> std::io::Result<usize> {
    let root = home.join(".codex");
    let until = now - Duration::minutes(2);
    let mut titles = String::new();
    let mut total = 0;
    let save = |sid: &str, start: DateTime<Utc>, lines: &Lines| -> std::io::Result<()> {
        let dir = root
            .join("sessions")
            .join(start.format("%Y").to_string())
            .join(start.format("%m").to_string())
            .join(start.format("%d").to_string());
        fs::create_dir_all(&dir)?;
        let name = format!(
            "rollout-{}-{}.jsonl",
            start.format("%Y-%m-%dT%H-%M-%S"),
            sid
        );
        write_lines(&dir.join(name), lines, until)
    };
    for ago in (0..DAYS).rev() {
        let light = ago > BUSY_DAYS;
        if !rnd.chance(if light { 25 } else { 60 }) {
            continue;
        }
        let start = (now - Duration::days(ago))
            .with_hour(rnd.int(8, 18) as u32)
            .unwrap_or(now)
            .min(now - Duration::minutes(rnd.int(60, 240)));
        let cwd = PROJECTS[rnd.int(0, 2) as usize].0;
        let model = rnd.pick(&CODEX_MODELS);
        let turns = if light { rnd.int(2, 6) } else { rnd.int(4, 16) };
        let sid = rnd.sid();
        let lines = rollout(rnd, &sid, None, (cwd, model), (start, now), turns);
        let end = lines[lines.len() - 1].0;
        save(&sid, start, &lines)?;
        let title = json!({"id": sid, "thread_name": rnd.pick(&CODEX_TITLES)});
        titles.push_str(&format!("{title}\n"));
        if rnd.chance(30) && end < until {
            let review = rnd.sid();
            let lines = rollout(
                rnd,
                &review,
                Some(&sid),
                (cwd, CODEX_REVIEWER),
                (end, now),
                1,
            );
            save(&review, end, &lines)?;
        }
        total += 1;
    }
    fs::write(root.join("session_index.jsonl"), titles)?;
    Ok(total)
}

/// The messages of one OpenCode or Kilo Code session, up to `until`. Returns when it ended.
fn opencode_messages(
    con: &rusqlite::Connection,
    rnd: &mut Rng,
    sid: &str,
    (provider, model): (&str, &str),
    (start, until): (DateTime<Utc>, DateTime<Utc>),
    (turns, prompts): (i64, bool),
) -> rusqlite::Result<DateTime<Utc>> {
    let mut at = start;
    let mut seq = 0;
    let mut add = |at: DateTime<Utc>, kind: &str, data: Value| -> rusqlite::Result<()> {
        seq += 1;
        if at <= until {
            let ms = at.timestamp_millis();
            con.execute(
                "INSERT INTO session_message VALUES(?1,?2,?3,?4,?5,?5,?6)",
                rusqlite::params![
                    format!("msg_{sid}_{seq}"),
                    sid,
                    kind,
                    seq,
                    ms,
                    data.to_string()
                ],
            )?;
        }
        Ok(())
    };
    let (mut fresh, mut cached) = (rnd.int(8_000, 13_000), 0);
    for _ in 0..turns {
        at += Duration::seconds(rnd.int(20, 150));
        if prompts {
            add(at, "user", json!({"text": rnd.pick(&PROMPTS)}))?;
        }
        for step in 0..rnd.int(1, 4) {
            at += Duration::seconds(rnd.int(4, 25));
            let out = rnd.int(150, 1_400);
            let reasoning = out * rnd.int(10, 50) / 100;
            let chars = if rnd.chance(4) {
                rnd.int(24_000, 40_000)
            } else {
                rnd.int(200, 5_000)
            };
            let ms = at.timestamp_millis();
            add(
                at,
                "assistant",
                json!({"model": {"id": model, "providerID": provider, "variant": of_session(sid, &["default", "high"])},
                    "time": {"created": ms, "completed": ms + 2_000},
                    "tokens": {"input": fresh, "output": out - reasoning, "reasoning": reasoning, "cache": {"read": cached, "write": 0}},
                    "content": [{"type": "tool", "id": format!("call_{sid}_{ms}_{step}"), "name": "bash", "state": {"status": "completed",
                        "input": {"command": rnd.pick(&COMMANDS)}, "content": [{"type": "text", "text": "x".repeat(chars as usize)}]}}]}),
            )?;
            cached += fresh;
            fresh = out + chars / 4;
        }
    }
    Ok(at)
}

/// The same year for OpenCode or Kilo Code, in the only database each one keeps, on some percent of the days (`few`, and
/// `many` lately). Returns how many sessions.
fn generate_opencode(
    home: &Path,
    name: &str,
    (few, many): (i64, i64),
    rnd: &mut Rng,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let dir = home.join(".local").join("share").join(name);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{name}.db"));
    let mut con = rusqlite::Connection::open(file).map_err(|e| e.to_string())?;
    let until = now - Duration::minutes(2);
    let mut write = || -> rusqlite::Result<usize> {
        let tx = con.transaction()?;
        tx.execute_batch(
            "CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_created INTEGER);
             CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER,
              time_updated INTEGER, data TEXT);",
        )?;
        let session =
            |id: &str, parent: Option<&str>, cwd: &str, title: &str, at: DateTime<Utc>| {
                tx.execute(
                    "INSERT INTO session_v2 VALUES(?,?,?,?,?)",
                    rusqlite::params![id, parent, cwd, title, at.timestamp_millis()],
                )
            };
        let mut total = 0;
        for ago in (0..DAYS).rev() {
            let light = ago > BUSY_DAYS;
            if ago != SURE_DAY && !rnd.chance(if light { few } else { many }) {
                continue;
            }
            let start = (now - Duration::days(ago))
                .with_hour(rnd.int(8, 18) as u32)
                .unwrap_or(now)
                .min(now - Duration::minutes(rnd.int(60, 240)));
            let cwd = PROJECTS[rnd.int(0, 2) as usize].0;
            let model = OPENCODE_MODELS[rnd.int(0, 2) as usize];
            let turns = if light { rnd.int(2, 6) } else { rnd.int(4, 14) };
            let sid = format!("ses_{}", rnd.sid().replace('-', ""));
            session(&sid, None, cwd, rnd.pick(&OPENCODE_TITLES), start)?;
            let end = opencode_messages(&tx, rnd, &sid, model, (start, until), (turns, true))?;
            if rnd.chance(30) && end < until {
                let sub = format!("ses_{}", rnd.sid().replace('-', ""));
                session(&sub, Some(&sid), cwd, "Explore the code", end)?;
                opencode_messages(&tx, rnd, &sub, model, (end, until), (2, false))?;
            }
            total += 1;
        }
        tx.commit()?;
        Ok(total)
    };
    write().map_err(|e| e.to_string())
}

/// One session of Pi, or of Command Code, which writes the same with other names.
fn pi_session(
    rnd: &mut Rng,
    pi: bool,
    sid: &str,
    (cwd, model): (&str, &str),
    start: DateTime<Utc>,
    turns: i64,
) -> Lines {
    let mut at = start;
    let entry = |at, kind: &str, rest: Value| {
        let mut e = json!({"type": kind, "timestamp": iso(at)});
        e.as_object_mut()
            .unwrap()
            .extend(rest.as_object().cloned().unwrap_or_default());
        (at, e)
    };
    let mut lines = vec![entry(
        at,
        "session",
        json!({"version": 3, "id": sid, "cwd": cwd}),
    )];
    if pi {
        lines.push(entry(
            at,
            "session_info",
            json!({"name": rnd.pick(&OPENCODE_TITLES)}),
        ));
        lines.push(entry(
            at,
            "thinking_level_change",
            json!({"thinkingLevel": of_session(sid, &["medium", "high"])}),
        ));
        let text = |size: usize| "x".repeat(size);
        let tool = |(name, size): (&str, usize)| json!({"name": name, "description": text(size)});
        let skill = |(name, size): (&str, usize)| {
            let about = text(size);
            format!("  <skill>\n    <name>{name}</name>\n    <description>{about}</description>\n    <location>/skills/{name}/SKILL.md</location>\n  </skill>\n")
        };
        let tools = [
            ("read", 900),
            ("bash", 1_100),
            ("edit", 1_300),
            ("write", 700),
            ("mcp__docs__search", 1_500),
        ];
        lines.push(entry(
            at,
            "message",
            json!({"message": {"role": "system", "content": "", "toolsAdded": tools.map(tool),
                "sections": {"preamble": text(2_600), "project_context": text(2_400),
                    "skills": OTHER_SKILLS.map(skill).concat()}}}),
        ));
    }
    let (mut fresh, mut cached) = (rnd.int(5_000, 9_000), 0);
    for _ in 0..turns {
        at += Duration::seconds(rnd.int(20, 150));
        let prompt = json!({"role": "user", "content": rnd.pick(&PROMPTS)});
        lines.push(entry(at, "message", json!({"message": prompt})));
        for _ in 0..rnd.int(1, 4) {
            at += Duration::seconds(rnd.int(4, 25));
            let out = rnd.int(150, 1_400);
            let chars = if rnd.chance(4) {
                rnd.int(24_000, 40_000)
            } else {
                rnd.int(200, 5_000)
            };
            let call = format!("call_{}", at.timestamp_millis());
            let input = json!({"command": rnd.pick(&COMMANDS)});
            let output = json!([{"type": "text", "text": "x".repeat(chars as usize)}]);
            let (reply, result) = if pi {
                (
                    json!({"message": {"role": "assistant", "model": model,
                        "content": [{"type": "toolCall", "id": call, "name": "bash", "arguments": input}],
                        "usage": {"input": fresh, "output": out, "reasoning": out / 3, "cacheRead": cached, "cacheWrite": 0}}}),
                    json!({"role": "toolResult", "toolCallId": call, "toolName": "bash", "content": output, "isError": false}),
                )
            } else {
                (
                    json!({"model": model, "message": {"role": "assistant",
                        "content": [{"type": "tool_use", "id": call, "name": "shell", "input": input}]},
                        "usage": {"inputTokens": fresh + cached, "outputTokens": out, "cacheReadTokens": cached, "cacheWriteTokens": 0}}),
                    json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": output}]}),
                )
            };
            lines.push(entry(at, "message", reply));
            lines.push(entry(
                at + Duration::seconds(2),
                "message",
                json!({"message": result}),
            ));
            cached += fresh;
            fresh = out + chars / 4;
        }
    }
    lines
}

/// The same year for Pi or Command Code, on a few days. Returns how many sessions.
fn generate_pi(
    home: &Path,
    src: &str,
    rnd: &mut Rng,
    now: DateTime<Utc>,
) -> std::io::Result<usize> {
    let pi = src == "pi";
    let root = home.join(if pi {
        ".pi/agent/sessions"
    } else {
        ".commandcode/projects"
    });
    let mut total = 0;
    for ago in (0..DAYS).rev() {
        let light = ago > BUSY_DAYS;
        if ago != SURE_DAY && !rnd.chance(if light { 5 } else { 15 }) {
            continue;
        }
        let start = (now - Duration::days(ago))
            .with_hour(rnd.int(8, 18) as u32)
            .unwrap_or(now)
            .min(now - Duration::minutes(rnd.int(60, 240)));
        let cwd = PROJECTS[rnd.int(0, 2) as usize].0;
        let (_, model) = rnd.pick(&OPENCODE_MODELS);
        let turns = if light { rnd.int(2, 6) } else { rnd.int(4, 14) };
        let sid = rnd.sid();
        let lines = pi_session(rnd, pi, &sid, (cwd, model), start, turns);
        let dir = root.join(cwd.replace('/', "-"));
        fs::create_dir_all(&dir)?;
        let name = if pi {
            format!("{}_{sid}.jsonl", start.format("%Y-%m-%dT%H-%M-%S-%3fZ"))
        } else {
            format!("{sid}.jsonl")
        };
        write_lines(&dir.join(name), &lines, now - Duration::minutes(2))?;
        total += 1;
    }
    Ok(total)
}

/// The demo's folder. Dropping it deletes it, whatever the way out.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Folder, String> {
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| e.to_string())?;
        let path = std::env::temp_dir().join(format!("{}{:016x}", PREFIX, u64::from_le_bytes(id)));
        fs::create_dir(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        Ok(Folder(path))
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn app(&self) -> PathBuf {
        self.0.join("app")
    }

    /// Tells `remove_stale` that this demo is still running.
    fn mark_alive(&self) {
        let _ = fs::write(self.0.join("alive"), b"");
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // Windows may take a moment to let go of the files of a process that has just ended
        for _ in 0..30 {
            match fs::remove_dir_all(&self.0) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => sleep(Wait::from_millis(100)),
                _ => return,
            }
        }
        eprintln!("Could not delete {}", self.0.display());
    }
}

/// Folders left behind by a demo that was killed or lost its power, with no sign of life for a day.
fn remove_stale(temp: &Path) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let seen = fs::metadata(e.path().join("alive"))
            .or_else(|_| e.metadata())
            .and_then(|m| m.modified());
        let old = seen
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > Wait::from_secs(24 * 3600));
        if old {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

fn fill(folder: &Folder, now: DateTime<Utc>) -> std::io::Result<usize> {
    let (home, app) = (folder.home(), folder.app());
    let agents = home.join(".claude").join("agents");
    fs::create_dir_all(&agents)?;
    for (name, _) in OWN_AGENTS {
        fs::write(
            agents.join(format!("{name}.md")),
            format!("---\nname: {name}\n---\n"),
        )?;
    }
    fs::create_dir_all(&app)?;
    fs::write(app.join("prices.json"), crate::start::PRICES)?;
    fs::write(
        home.join(".claude").join("settings.json"),
        json!({"autoCompactWindow": COMPACT_AT}).to_string(),
    )?;
    fs::create_dir_all(home.join(".codex"))?;
    fs::write(
        home.join(".codex").join("config.toml"),
        "model_reasoning_effort = \"high\"\n",
    )?;
    let cut = add_days(today_local(), -10).format("%Y-%m-%d").to_string();
    fs::write(
        app.join("clients.json"),
        json!({"clients": {"acme": ["/code/acme/"], "blue-harbor": ["/code/blue-harbor/"]}, "cut": cut}).to_string(),
    )?;
    fs::write(
        app.join("plan.json"),
        json!({"at": now.timestamp_millis(), "limits": [
            {"kind": "five_hour", "percentUsed": 46, "resetsAt": iso(now + Duration::minutes(130))},
            {"kind": "seven_day", "percentUsed": 61, "resetsAt": iso(now + Duration::hours(53))}]})
        .to_string(),
    )?;
    generate(&home, SEED, now)
}

struct Args {
    port: u16,
    lang: String,
    currency: String,
    open: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut port, mut lang, mut currency, mut open) = (7879, "en".to_string(), None, true);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--no-open" {
            open = false;
            continue;
        }
        let v = it.next().map(String::as_str).unwrap_or("");
        match (a.as_str(), v) {
            ("--port", v) => {
                port = v
                    .parse()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or("--port needs a number from 1 to 65535")?
            }
            ("--lang", "en" | "es") => lang = v.to_string(),
            ("--lang", _) => return Err("--lang must be en or es".into()),
            ("--currency", "USD" | "EUR") => currency = Some(v.to_string()),
            ("--currency", _) => return Err("--currency must be USD or EUR".into()),
            _ => return Err(format!("Unknown option: {}", a)),
        }
    }
    // same pairing as the language button of the page
    let currency = currency.unwrap_or_else(|| if lang == "es" { "EUR" } else { "USD" }.to_string());
    Ok(Args {
        port,
        lang,
        currency,
        open,
    })
}

/// A fake home on every system. The agents' own variables and the WSL ones would lead to the real folders, and the
/// user's own TOKENOMETRO_* must not reach the demo.
fn isolate(cmd: &mut Command, folder: &Folder, a: &Args) {
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_uppercase();
        if name == "CLAUDE_CONFIG_DIR"
            || name == "CODEX_HOME"
            || name == "XDG_DATA_HOME"
            || name == "XDG_CONFIG_HOME"
            || name == "OPENCODE_DB"
            || name == "KILO_DB"
            || name.starts_with("PI_CODING_AGENT_")
            || name.starts_with("WSL_")
            || name.starts_with("TOKENOMETRO_")
        {
            cmd.env_remove(&k);
        }
    }
    let home = folder.home();
    cmd.env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("TOKENOMETRO_HOME", folder.app())
        .env("TOKENOMETRO_DEMO", "1")
        .env("TOKENOMETRO_PORT", a.port.to_string())
        .env("TOKENOMETRO_LANG", &a.lang)
        .env("TOKENOMETRO_CURRENCY", &a.currency)
        .env("TOKENOMETRO_UPDATE_CHECK", "0")
        .env("TOKENOMETRO_PRICE_REFRESH", "0");
}

/// Ctrl+C reaches parent and child alike. The parent must outlive it to delete the folder.
mod interrupt {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    pub static ASKED: AtomicBool = AtomicBool::new(false);
    #[cfg(windows)]
    static CLEAN: AtomicBool = AtomicBool::new(false);

    #[cfg(windows)]
    pub fn catch() {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleCtrlHandler(
                handler: unsafe extern "system" fn(u32) -> i32,
                add: i32,
            ) -> i32;
        }
        const CTRL_BREAK_EVENT: u32 = 1;
        unsafe extern "system" fn handler(event: u32) -> i32 {
            ASKED.store(true, SeqCst);
            // closing the window ends the process as soon as this returns, or after about 5 seconds
            if event > CTRL_BREAK_EVENT {
                while !CLEAN.load(SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            1
        }
        unsafe {
            SetConsoleCtrlHandler(handler, 1);
        }
    }

    #[cfg(unix)]
    pub fn catch() {
        extern "C" {
            fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        }
        extern "C" fn handler(_: i32) {
            ASKED.store(true, SeqCst);
        }
        const SIGHUP: i32 = 1;
        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;
        for s in [SIGHUP, SIGINT, SIGTERM] {
            unsafe {
                signal(s, handler);
            }
        }
    }

    pub fn asked() -> bool {
        ASKED.load(SeqCst)
    }

    pub fn clean() {
        #[cfg(windows)]
        CLEAN.store(true, SeqCst);
    }
}

/// Closing its stdin asks the child to stop; it is killed only if it does not.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        for _ in 0..20 {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            sleep(Wait::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve_until_stopped(a: &Args, open_browser: fn(&str)) -> Result<(), String> {
    let port = a.port.to_string();
    if crate::start::listening(&port) {
        return Err(format!(
            "Port {} is already in use: try  tokenometro demo --port {}",
            port,
            if a.port == u16::MAX {
                a.port - 1
            } else {
                a.port + 1
            }
        ));
    }
    remove_stale(&std::env::temp_dir());
    println!("Preparing a year of made-up sessions...");
    let folder = Folder::new()?;
    folder.mark_alive();
    let sessions = fill(&folder, crate::timeutil::utc_now())
        .map_err(|e| format!("Could not write the demo data: {}", e))?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg(CHILD).stdin(Stdio::piped()).stdout(Stdio::null());
    isolate(&mut cmd, &folder, a);
    // declared after the folder, so it is dropped first: the server ends before its files go
    let mut server = Server(
        cmd.spawn()
            .map_err(|e| format!("Could not start the demo: {}", e))?,
    );

    let mut ready = false;
    let mut ticks = 0u32;
    while !interrupt::asked() {
        if let Ok(Some(status)) = server.0.try_wait() {
            // the same Ctrl+C may have reached the child first
            sleep(Wait::from_millis(200));
            if interrupt::asked() || status.success() {
                break;
            }
            return Err(format!("The demo server stopped ({})", status));
        }
        if !ready && crate::start::answers(&port) {
            ready = true;
            let control = folder.app().join(".control");
            let url = crate::start::dashboard_url(&port, &control.to_string_lossy())?;
            println!(
                "Demo with {} made-up sessions: {}  (Ctrl+C to stop; nothing is kept)",
                sessions, url
            );
            if a.open {
                // the printed address keeps its own code, for another browser
                open_browser(&crate::start::dashboard_url(
                    &port,
                    &control.to_string_lossy(),
                )?);
            }
        }
        ticks += 1;
        if ticks.is_multiple_of(600) {
            folder.mark_alive();
        }
        sleep(Wait::from_millis(100));
    }
    Ok(())
}

pub fn run(args: &[String], open_browser: fn(&str)) -> Result<(), String> {
    let a = parse(args)?;
    interrupt::catch();
    let r = serve_until_stopped(&a, open_browser);
    interrupt::clean();
    r
}

/// A real install builds this hourly. The demo fakes a week of it so the cards have passed the study,
/// except the cheapest one, left under study to show what that looks like. The one already applied also gets
/// the photos from before the change.
fn seed_history(app: &App) -> Result<(), String> {
    let con = db::connect(app)?;
    let since = add_days(today_local(), -APPLIED_DAYS)
        .format("%Y-%m-%d")
        .to_string();
    db::exec(
        &con,
        "INSERT OR REPLACE INTO applied(id, at, day, prev, backup) VALUES(?,?,?,?,'')",
        &[
            db::s(APPLIED),
            db::s(&format!("{since}T10:00:00")),
            db::s(&since),
            db::s(&json!({"autoCompactWindow": crate::settings::absent()}).to_string()),
        ],
    )?;
    let mut ctx = Ctx::new();
    ctx.set_lang(&app.lang_default, app);
    let r = crate::data::data(app, &ctx, 7, ALL, &app.cut_default())?;
    let mut recs: Vec<&Map<String, Value>> = r
        .get("recs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let impact = |x: &Map<String, Value>| x.get("impact").and_then(Value::as_f64).unwrap_or(0.0);
    recs.sort_by(|a, b| impact(a).total_cmp(&impact(b)));
    for (i, x) in recs.iter().enumerate() {
        let applied = x.get("id").and_then(Value::as_str) == Some(APPLIED);
        let days = if applied {
            APPLIED_DAYS + 1 + 14
        } else if i == 0 && recs.len() > 1 {
            1
        } else {
            7
        };
        let col = |k: &str| x.get(k).map_or(Sql::Null, db::from_json);
        for d in 0..days {
            let before = applied && d > APPLIED_DAYS;
            let day = add_days(today_local(), -d).format("%Y-%m-%d").to_string();
            db::exec(
                &con,
                "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
                &[
                    Sql::Text(day),
                    col("id"),
                    if before {
                        db::s("todo")
                    } else {
                        col("status")
                    },
                    if before {
                        Sql::Real(WASTED_BEFORE)
                    } else {
                        col("impact")
                    },
                    if before {
                        Sql::Real(COMPACTIONS_BEFORE)
                    } else {
                        col("metric")
                    },
                ],
            )?;
        }
    }
    Ok(())
}

/// Windows' antivirus checks every new file the first time it is opened, some 7 ms each: one by one that is
/// most of the start.
fn read_ahead(app: &App) {
    let mut files = Vec::new();
    let p = &app.paths;
    for dirs in [
        &p.projects_dirs,
        &p.codex_dirs,
        &p.pi_dirs,
        &p.commandcode_dirs,
    ] {
        for d in dirs {
            crate::ingest::walk_jsonl(d, &mut files);
        }
    }
    let size = files.len().div_ceil(8).max(1);
    std::thread::scope(|s| {
        for part in files.chunks(size) {
            s.spawn(move || {
                for f in part {
                    let _ = fs::read(f);
                }
            });
        }
    });
}

/// What the child runs, already inside the fake home.
pub fn serve() -> Result<(), String> {
    if !is_demo() {
        return Err("Use: tokenometro demo".into());
    }
    let app = Arc::new(App::new());
    // if the parent was killed nobody else will delete the folder; the name check keeps a hand-made
    // environment from pointing this at someone's data
    let _folder = Path::new(&paths::tenv("HOME", ""))
        .parent()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(PREFIX))
        })
        .map(|p| Folder(p.to_path_buf()));
    let orphan = Arc::new(AtomicBool::new(false));
    let (watched, gone) = (app.clone(), orphan.clone());
    std::thread::spawn(move || {
        // ends when the parent closes the pipe or dies, however it dies
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        gone.store(true, SeqCst);
        watched.stop.store(true, SeqCst);
    });
    read_ahead(&app);
    crate::ingest::ingest(&app)?;
    seed_history(&app)?;
    if orphan.load(SeqCst) {
        return Ok(());
    }
    crate::server::run_server(app)
}

pub fn is_demo() -> bool {
    paths::tenv("DEMO", "0") == "1"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_child_gets_a_fake_home_on_every_os() {
        let leaks = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "OPENCODE_DB",
            "KILO_DB",
            "PI_CODING_AGENT_DIR",
            "PI_CODING_AGENT_SESSION_DIR",
            "WSL_DISTRO_NAME",
            "WSL_INTEROP",
            "TOKENOMETRO_AUTO_APPLY",
        ];
        for k in leaks {
            std::env::set_var(k, "/real");
        }
        // a path that is never made: dropping the Folder finds nothing to delete
        let folder = Folder(PathBuf::from("no-such-demo-folder"));
        let args = Args {
            port: 7879,
            lang: "en".to_string(),
            currency: "USD".to_string(),
            open: false,
        };
        let mut cmd = Command::new("tokenometro");
        isolate(&mut cmd, &folder, &args);
        for k in leaks {
            std::env::remove_var(k);
        }
        let envs: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        for k in leaks {
            assert_eq!(envs.get(std::ffi::OsStr::new(k)), Some(&None), "{k}");
        }
        for k in ["HOME", "USERPROFILE"] {
            let home = envs[std::ffi::OsStr::new(k)].unwrap();
            assert_eq!(home, folder.home().as_os_str(), "{k}");
        }
    }
}
