//! Why the spend changed at a date: amounts for each cause that add up to the whole difference, and in which folders.
use crate::config::{match_group, short_path, App, Ctx};
use crate::data::repo_root;
use crate::db::{self, s, SqlArg};
use crate::obj;
use crate::pyfmt::*;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const FOLDERS_SHOWN: usize = 5;
/// A smaller difference than this part of the spend is not worth a reason.
const SAME: f64 = 0.05;

/// In the order of the arguments of `cost`; "price" stands for its last three.
const CAUSES: [&str; 8] = [
    "msgs", "turns", "ctx", "cache", "write", "reply", "subs", "price",
];
const FIGURES: usize = 10;

pub struct Cause {
    pub id: &'static str,
    /// None on the side with nothing to work it out from.
    pub was: Option<f64>,
    pub now: Option<f64>,
    pub cost: f64,
}

pub struct Change {
    pub was: f64,
    pub now: f64,
    /// The one that weighs most first.
    pub causes: Vec<Cause>,
    /// The model with most of the spend of the main conversation on each side, and its part of it.
    pub models: [Option<(String, f64)>; 2],
    /// Name, before and after; the one that changed most first.
    pub folders: Vec<(String, f64, f64)>,
}

#[derive(Default)]
struct Side {
    msgs: f64,
    turns: f64,
    wrote: f64,
    read: f64,
    out: f64,
    cost_wrote: f64,
    cost_read: f64,
    cost_out: f64,
    /// What was written to the context, had it all been plain input.
    cost_plain: f64,
    subs: f64,
    models: BTreeMap<String, f64>,
}

impl Side {
    fn main(&self) -> f64 {
        self.cost_wrote + self.cost_read + self.cost_out
    }

    fn figures(&self, days: f64, by_message: bool) -> [Option<f64>; FIGURES] {
        let per = |a: f64, b: f64| (b > 0.0).then(|| a / b);
        let times = if by_message { self.msgs } else { days };
        let ctx = self.wrote + self.read;
        [
            per(times, days),
            per(self.turns, times),
            per(ctx, self.turns),
            per(self.read, ctx),
            per(self.cost_wrote, self.cost_plain),
            per(self.out, self.turns),
            per(self.subs, times),
            per(self.cost_read, self.read),
            per(self.cost_plain, self.wrote),
            per(self.cost_out, self.out),
        ]
    }

    fn top_model(&self) -> Option<(String, f64)> {
        let (model, cost) = self.models.iter().max_by(|a, b| a.1.total_cmp(b.1))?;
        (*cost > 0.0).then(|| (model.clone(), cost / self.main()))
    }
}

fn cost([msgs, turns, ctx, cache, write, reply, subs, read, input, output]: [f64; FIGURES]) -> f64 {
    let context = cache * read + (1.0 - cache) * write * input;
    msgs * (turns * (ctx * context + reply * output) + subs)
}

/// What each cause adds to the cost. They multiply each other, so the effect of one depends on which
/// others have changed already: its mean over every possible order (the Shapley value) favours none,
/// and the eight add up to the difference.
fn shares(was: [f64; FIGURES], now: [f64; FIGURES]) -> [f64; CAUSES.len()] {
    // a set of causes is a number with one bit for each
    let has = |set: usize, cause: usize| set >> cause.min(CAUSES.len() - 1) & 1 == 1;
    let costs: Vec<f64> = (0..1 << CAUSES.len())
        .map(|set| {
            cost(std::array::from_fn(|k| {
                if has(set, k) {
                    now[k]
                } else {
                    was[k]
                }
            }))
        })
        .collect();
    // how many sets of each size the other seven can make
    const SETS: [f64; CAUSES.len()] = [1.0, 7.0, 21.0, 35.0, 35.0, 21.0, 7.0, 1.0];
    std::array::from_fn(|cause| {
        (0..costs.len())
            .filter(|set| !has(*set, cause))
            .map(|set| {
                let effect = costs[set | 1 << cause] - costs[set];
                effect / SETS[set.count_ones() as usize] / CAUSES.len() as f64
            })
            .sum()
    })
}

/// The repository a folder is in. The worktrees that agents make for their sessions belong to the one
/// they come from: each has a folder of its own, and none would ever have a "before".
fn repository(path: &str) -> String {
    let root = repo_root(path);
    let mut repo = match root.split_once("/.claude/worktrees/") {
        Some((repo, _)) => repo.to_string(),
        None => linked_repository(&root).unwrap_or(root),
    };
    // VS Code writes the letter of the disk in lower case
    if repo.as_bytes().get(1) == Some(&b':') {
        repo[..1].make_ascii_uppercase();
    }
    repo
}

/// Where the repository of a worktree is, which its `.git` says: there it is a file.
fn linked_repository(root: &str) -> Option<String> {
    let link = std::fs::read_to_string(Path::new(root).join(".git")).ok()?;
    let link = link.replace('\\', "/");
    let (repo, _) = link
        .trim_start_matches("gitdir:")
        .trim()
        .split_once("/.git/worktrees/")?;
    Path::new(repo).is_absolute().then(|| repo.to_string())
}

fn place(app: &App, ctx: &Ctx, project: &str) -> String {
    if project.is_empty() {
        return ctx.tr(app, "(no folder)", "(sin carpeta)").to_string();
    }
    match_group(&app.projects_cfg, project).unwrap_or_else(|| {
        let repo = repository(project);
        // the root of the disk is left without a name
        short_path(app, ctx, if repo.is_empty() { project } else { &repo })
    })
}

/// The spend from the day `frm` until the day before `cut` against the one from `cut` to `to`. `days`:
/// what each side is divided by, its days or 1 for the total. `terms`: those of `cost_terms_for`.
pub fn change(
    con: &Connection,
    app: &App,
    ctx: &Ctx,
    terms: &Obj,
    [frm, cut, to]: [&str; 3],
    days: [f64; 2],
    cond: &str,
    ca: &[SqlArg],
) -> Result<Change, String> {
    let [inp, out, cr, cw] = ["inp", "out", "cr", "cw"].map(|k| str_of(terms, k));
    let plain = inp.replace("inp*", "(inp+cw5+cw1h)*");
    let mut args = vec![s(cut), s(frm), s(to)];
    args.extend(ca.iter().cloned());
    let rows = db::q(
        con,
        &format!(
            "SELECT day >= ? later, project, model, sidechain=1 sub, COUNT(*) turns, SUM(inp+cw5+cw1h) wrote, SUM(cr) read, SUM(out) reply, SUM({inp}+{cw}) c_wrote, SUM({cr}) c_read, SUM({out}) c_out, SUM({plain}) c_plain FROM msgs WHERE day BETWEEN ? AND ?{cond} GROUP BY 1, 2, 3, 4"
        ),
        &args,
    )?;
    let mut sides = [Side::default(), Side::default()];
    let mut names: HashMap<String, String> = HashMap::new();
    let mut folders: BTreeMap<String, [f64; 2]> = BTreeMap::new();
    for r in &rows {
        let at = i_of(r, "later") as usize;
        let [c_wrote, c_read, c_out] = ["c_wrote", "c_read", "c_out"].map(|k| f_of(r, k));
        let total = c_wrote + c_read + c_out;
        let name = names
            .entry(str_of(r, "project"))
            .or_insert_with_key(|p| place(app, ctx, p));
        folders.entry(name.clone()).or_default()[at] += total / days[at];
        let side = &mut sides[at];
        if i_of(r, "sub") == 1 {
            side.subs += total;
            continue;
        }
        side.turns += f_of(r, "turns");
        side.wrote += f_of(r, "wrote");
        side.read += f_of(r, "read");
        side.out += f_of(r, "reply");
        side.cost_wrote += c_wrote;
        side.cost_read += c_read;
        side.cost_out += c_out;
        side.cost_plain += f_of(r, "c_plain");
        *side.models.entry(str_of(r, "model")).or_default() += total;
    }
    for r in db::q(
        con,
        &format!("SELECT day >= ? later, COUNT(*) n FROM prompts WHERE day BETWEEN ? AND ?{cond} GROUP BY 1"),
        &args,
    )? {
        sides[i_of(&r, "later") as usize].msgs = f_of(&r, "n");
    }
    let [a, b] = &sides;
    // some agents run without messages: then the turns are counted by day
    let spent = |x: &Side| x.main() + x.subs > 0.0;
    let by_message = sides.iter().all(|x| x.msgs > 0.0 || !spent(x)) && a.msgs + b.msgs > 0.0;
    let was = a.figures(days[0], by_message);
    let now = b.figures(days[1], by_message);
    // what a side cannot tell is taken as unchanged
    let filled = |x: &[Option<f64>; FIGURES], y: &[Option<f64>; FIGURES]| {
        std::array::from_fn(|k| x[k].or(y[k]).unwrap_or(0.0))
    };
    let costs = shares(filled(&was, &now), filled(&now, &was));
    let mut causes: Vec<Cause> = CAUSES
        .iter()
        .enumerate()
        .filter(|(_, id)| by_message || **id != "msgs")
        .map(|(k, id)| Cause {
            id: match *id {
                "turns" if !by_message => "turns_day",
                "subs" if !by_message => "subs_day",
                id => id,
            },
            was: was[k],
            now: now[k],
            cost: costs[k],
        })
        .collect();
    causes.sort_by(|x, y| y.cost.abs().total_cmp(&x.cost.abs()));
    let mut folders: Vec<(String, f64, f64)> = folders
        .into_iter()
        .map(|(name, [was, now])| (name, was, now))
        .collect();
    folders.sort_by(|x, y| (y.2 - y.1).abs().total_cmp(&(x.2 - x.1).abs()));
    Ok(Change {
        was: (a.main() + a.subs) / days[0],
        now: (b.main() + b.subs) / days[1],
        causes,
        models: [a.top_model(), b.top_model()],
        folders,
    })
}

impl Change {
    /// With nothing spent on one side there is no change to explain, only a start or an end.
    pub fn explained(&self) -> bool {
        self.was > 0.0 && self.now > 0.0
    }

    /// The main reason, to go after "mostly because"; None when the spend is about the same.
    pub fn reason<'a>(&self, app: &'a App, ctx: &'a Ctx) -> Option<&'a str> {
        let up = self.now > self.was;
        if !self.explained() || (self.now - self.was).abs() < SAME * self.was {
            return None;
        }
        let main = self.causes.iter().find(|c| (c.cost > 0.0) == up)?;
        let (en, es) = match (main.id, up) {
            ("msgs", true) => ("you send more messages", "mandas más mensajes"),
            ("msgs", false) => ("you send fewer messages", "mandas menos mensajes"),
            ("turns", true) => (
                "each message takes more turns",
                "cada mensaje necesita más turnos",
            ),
            ("turns", false) => (
                "each message takes fewer turns",
                "cada mensaje necesita menos turnos",
            ),
            ("turns_day", true) => ("the agent takes more turns", "el agente hace más turnos"),
            ("turns_day", false) => ("the agent takes fewer turns", "el agente hace menos turnos"),
            ("ctx", true) => (
                "each turn carries more context",
                "cada turno lleva más contexto",
            ),
            ("ctx", false) => (
                "each turn carries less context",
                "cada turno lleva menos contexto",
            ),
            ("cache", true) => (
                "less of the context is read from the cache",
                "se lee menos contexto de la caché",
            ),
            ("cache", false) => (
                "more of the context is read from the cache",
                "se lee más contexto de la caché",
            ),
            ("write", true) => (
                "writing to the cache costs more",
                "escribir en la caché sale más caro",
            ),
            ("write", false) => (
                "writing to the cache costs less",
                "escribir en la caché sale más barato",
            ),
            ("reply", true) => ("the replies are longer", "las respuestas son más largas"),
            ("reply", false) => ("the replies are shorter", "las respuestas son más cortas"),
            ("price", true) => ("you use more expensive models", "usas modelos más caros"),
            ("price", false) => ("you use cheaper models", "usas modelos más baratos"),
            (_, true) => ("subagents spend more", "los subagentes gastan más"),
            (_, false) => ("subagents spend less", "los subagentes gastan menos"),
        };
        Some(ctx.tr(app, en, es))
    }

    pub fn json(&self, app: &App, ctx: &Ctx) -> Value {
        let explained = self.explained();
        let model = |m: &Option<(String, f64)>| match m {
            Some((name, share)) => {
                obj! {"model" => val_s(name), "share" => val_f(round_n(*share, 4))}
            }
            None => Value::Null,
        };
        let why = self.causes.iter().map(|c| {
            let (was, now) = match c.id {
                "price" => (model(&self.models[0]), model(&self.models[1])),
                _ => (
                    c.was.map_or(Value::Null, val_f),
                    c.now.map_or(Value::Null, val_f),
                ),
            };
            let cost = if explained {
                val_f(c.cost)
            } else {
                Value::Null
            };
            obj! {"id" => val_s(c.id), "was" => was, "now" => now, "cost" => cost}
        });
        let shown = if explained { &self.folders[..] } else { &[] };
        let (top, others) = shown.split_at(shown.len().min(FOLDERS_SHOWN));
        obj! {
            "was" => val_f(self.was),
            "now" => val_f(self.now),
            "cause" => self.reason(app, ctx).map_or(Value::Null, val_s),
            "why" => Value::Array(why.collect()),
            "where" => Value::Array(top.iter().map(|(name, was, now)| {
                obj! {"folder" => val_s(name), "was" => val_f(*was), "now" => val_f(*now)}
            }).collect()),
            "others" => if others.is_empty() { Value::Null } else { obj! {
                "n" => val_i(others.len() as i64),
                "was" => val_f(others.iter().map(|x| x.1).sum()),
                "now" => val_f(others.iter().map(|x| x.2).sum()),
            } },
        }
    }
}
