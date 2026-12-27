//! Why the spend changed between the two sides of a date: the causes, the folders and the texts that tell it.
mod support;

use chrono::{Datelike, Duration};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::db::{self, i, s, SqlArg};
use tokenometro::reports::digest;
use tokenometro::timeutil::today_local;

const OPUS: &str = "claude-opus-5-5";
const FABLE: &str = "claude-fable-5-1";

#[derive(Clone, Copy)]
struct Turn<'a> {
    project: &'a str,
    model: &'a str,
    src: &'a str,
    sub: bool,
    inp: i64,
    cw5: i64,
    cw1h: i64,
    cr: i64,
    out: i64,
}

/// A turn that reads nine tenths of its context from the cache.
const TURN: Turn = Turn {
    project: "/work/demo",
    model: OPUS,
    src: "claude",
    sub: false,
    inp: 0,
    cw5: 10_000,
    cw1h: 0,
    cr: 90_000,
    out: 1_000,
};

/// A turn that costs 4 $.
const PLAIN: Turn = Turn {
    inp: 1_000_000,
    cw5: 0,
    cr: 0,
    out: 0,
    ..TURN
};

/// What was asked and answered so many days ago.
fn day(app: &App, ago: i64, messages: usize, turns: &[Turn]) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let id = || s(&format!("x{}", N.fetch_add(1, Ordering::Relaxed)));
    let con = db::connect(app).unwrap();
    let day = (today_local() - Duration::days(ago)).to_string();
    for _ in 0..messages {
        db::exec(
            &con,
            "INSERT INTO prompts(uuid, day, session, client, chars, src) VALUES(?,?,'one','otros',10,'claude')",
            &[id(), s(&day)],
        )
        .unwrap();
    }
    for t in turns {
        let of: Vec<SqlArg> = vec![
            id(),
            s(&format!("{day}T10:00:00.000Z")),
            s(&day),
            s(t.project),
            s(t.model),
            s(t.src),
            i(t.sub as i64),
            i(t.inp),
            i(t.cw5),
            i(t.cw1h),
            i(t.cr),
            i(t.out),
        ];
        db::exec(
            &con,
            "INSERT INTO msgs(id, ts, day, project, model, src, sidechain, inp, cw5, cw1h, cr, out, hour, session, client, think, web) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,10,'one','otros',0,0)",
            &of,
        )
        .unwrap();
    }
}

/// The same day all through the week before the default date, and another one in the week since.
fn weeks(app: &App, before: (usize, &[Turn]), after: (usize, &[Turn])) {
    for ago in 1..=7 {
        day(app, ago + 7, before.0, before.1);
        day(app, ago, after.0, after.1);
    }
}

fn compare(app: &App, cut: &str, src: &str) -> Value {
    data_by(app, &Ctx::new(), 7, ALL, cut, src).unwrap()["compare"].clone()
}

fn change(app: &App) -> Value {
    compare(app, &app.cut_default(), ALL)["change"].clone()
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn a_single_cause_takes_the_whole_difference() {
    let _g = lock();
    let of = |t: Turn<'static>| (2, vec![t; 4]);
    let usual = of(TURN);
    let cases = [
        (
            "msgs",
            (4, vec![TURN; 8]),
            "you send more messages",
            "you send fewer messages",
        ),
        (
            "turns",
            (2, vec![TURN; 8]),
            "each message takes more turns",
            "each message takes fewer turns",
        ),
        (
            "ctx",
            of(Turn {
                cw5: 20_000,
                cr: 180_000,
                ..TURN
            }),
            "each turn carries more context",
            "each turn carries less context",
        ),
        (
            "cache",
            of(Turn {
                cw5: 50_000,
                cr: 50_000,
                ..TURN
            }),
            "less of the context is read from the cache",
            "more of the context is read from the cache",
        ),
        (
            "write",
            of(Turn {
                cw5: 0,
                cw1h: 10_000,
                ..TURN
            }),
            "writing to the cache costs more",
            "writing to the cache costs less",
        ),
        (
            "reply",
            of(Turn { out: 3_000, ..TURN }),
            "the replies are longer",
            "the replies are shorter",
        ),
        (
            "price",
            of(Turn {
                model: FABLE,
                ..TURN
            }),
            "you use more expensive models",
            "you use cheaper models",
        ),
        (
            "subs",
            (
                2,
                [vec![TURN; 4], vec![Turn { sub: true, ..TURN }]].concat(),
            ),
            "subagents spend more",
            "subagents spend less",
        ),
    ];
    for (id, other, up, down) in &cases {
        for (before, after, cause) in [(&usual, other, up), (other, &usual, down)] {
            let _env = Env::new();
            let app = App::new();
            weeks(&app, (before.0, &before.1), (after.0, &after.1));
            let c = change(&app);
            let diff = num(&c["now"]) - num(&c["was"]);
            assert_eq!(diff > 0.0, cause == up, "{id}: {c}");
            for part in c["why"].as_array().unwrap() {
                let expected = if part["id"] == *id { diff } else { 0.0 };
                assert!(close(num(&part["cost"]), expected), "{id}: {c}");
            }
            assert_eq!(c["why"][0]["id"], *id);
            assert_eq!(c["cause"], **cause);
        }
    }
}

#[test]
fn the_causes_add_up_to_the_difference_when_everything_changes() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let codex = Turn {
        model: "gpt-5.2-codex",
        src: "codex",
        inp: 30_000,
        cw5: 0,
        cr: 70_000,
        ..TURN
    };
    let helper = Turn {
        sub: true,
        model: "claude-haiku-4-5",
        ..TURN
    };
    weeks(
        &app,
        (5, &[TURN, TURN, TURN, codex, helper]),
        (
            3,
            &[
                Turn {
                    model: FABLE,
                    cw5: 0,
                    cw1h: 40_000,
                    cr: 160_000,
                    out: 2_500,
                    ..TURN
                },
                TURN,
                codex,
                codex,
                TURN,
                TURN,
                helper,
                helper,
                helper,
            ],
        ),
    );
    let all = compare(&app, &app.cut_default(), ALL);
    let c = &all["change"];
    let why = c["why"].as_array().unwrap();
    let costs: Vec<f64> = why.iter().map(|x| num(&x["cost"])).collect();
    let (was, now) = (num(&c["was"]), num(&c["now"]));
    assert!(close(costs.iter().sum::<f64>(), now - was), "{c}");
    assert!(close(was, num(&all["before"]["cost_day"])), "{all}");
    assert!(close(now, num(&all["after"]["cost_day"])), "{all}");
    assert_eq!(why.len(), 8);
    assert!(
        costs.windows(2).all(|x| x[0].abs() >= x[1].abs()),
        "the largest goes first: {costs:?}"
    );
    let of = |id: &str| why.iter().find(|x| x["id"] == id).unwrap();
    assert_eq!(num(&of("msgs")["was"]), 5.0);
    assert_eq!(num(&of("turns")["was"]), 0.8);
    assert_eq!(num(&of("turns")["now"]), 2.0);
    assert_eq!(num(&of("ctx")["was"]), 100_000.0);
    assert_eq!(of("price")["was"]["model"], OPUS);
    assert_eq!(of("price")["now"]["model"], FABLE);
    let share = num(&of("price")["now"]["share"]);
    assert!(share > 0.4 && share < 0.9, "{share}");
    // one agent alone is explained with its own figures
    let one = compare(&app, &app.cut_default(), "codex");
    let ids: Vec<&Value> = one["change"]["why"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["id"])
        .collect();
    assert!(close(
        num(&one["change"]["now"]),
        num(&one["after"]["cost_day"])
    ));
    // its messages are not in the records: the turns are counted by day
    assert!(ids.contains(&&json!("turns_day")) && ids.contains(&&json!("subs_day")));
    assert!(!ids.contains(&&json!("msgs")) && !ids.contains(&&json!("turns")));
}

#[test]
fn both_sides_have_the_same_whole_days() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    weeks(&app, (1, &[PLAIN]), (1, &[PLAIN]));
    day(&app, 0, 9, &[PLAIN; 9]);
    let ago = |n: i64| (today_local() - Duration::days(n)).to_string();
    let c = compare(&app, &app.cut_default(), ALL);
    assert_eq!(
        json!([c["before"]["frm"], c["before"]["to"], c["before"]["days"]]),
        json!([ago(14), ago(8), 7])
    );
    assert_eq!(
        json!([c["after"]["frm"], c["after"]["to"], c["after"]["days"]]),
        json!([ago(7), ago(1), 7]),
        "today is not over"
    );
    assert_eq!(num(&c["after"]["cost_day"]), 4.0);
    assert_eq!(c["change"]["cause"], Value::Null, "nothing has changed");
    // the date can be today, and then there is nothing else to compare with yesterday
    let c = compare(&app, &ago(0), ALL);
    assert_eq!(
        json!([c["before"]["to"], c["before"]["days"], c["after"]["to"]]),
        json!([ago(1), 1, ago(0)])
    );
    let c = &c["change"];
    assert_eq!(num(&c["now"]), 36.0);
    // but part of a day does not explain anything
    assert_eq!(json!([c["cause"], c["where"]]), json!([null, []]));
    assert_eq!(c["why"][0]["cost"], Value::Null);
}

#[test]
fn a_side_without_spend_leaves_nothing_to_explain() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    day(&app, 3, 2, &[PLAIN]);
    let c = change(&app);
    assert_eq!(c["cause"], Value::Null);
    assert_eq!(c["where"], json!([]));
    for part in c["why"].as_array().unwrap() {
        assert_eq!(part["cost"], Value::Null, "{c}");
    }
    // the figures of the other side are still there to see
    let turns = |c: &Value| {
        let all = c["why"].as_array().unwrap();
        all.iter().find(|x| x["id"] == "turns").cloned().unwrap()
    };
    assert_eq!(turns(&c)["was"], Value::Null);
    assert_eq!(num(&turns(&c)["now"]), 0.5);
}

#[test]
fn what_a_side_cannot_tell_is_taken_as_unchanged() {
    let _g = lock();
    let helper = Turn { sub: true, ..PLAIN };
    let cases = [
        // only subagents worked before: there is no context nor reply to compare with
        ("turns", (1, vec![helper]), [0.0, 1.0]),
        // no message is known before: the turns of both sides are counted by day
        ("turns_day", (0, vec![helper, TURN]), [1.0, 1.0]),
    ];
    for (id, before, turns) in &cases {
        let _env = Env::new();
        let app = App::new();
        weeks(&app, (before.0, &before.1), (1, &[helper, TURN]));
        let c = change(&app);
        let diff = num(&c["now"]) - num(&c["was"]);
        let why = c["why"].as_array().unwrap();
        let part = why.iter().find(|x| x["id"] == *id).unwrap();
        assert_eq!([&part["was"], &part["now"]].map(num), *turns, "{c}");
        for part in why {
            let expected = if part["id"] == *id { diff } else { 0.0 };
            assert!(close(num(&part["cost"]), expected), "{id}: {c}");
        }
    }
}

#[test]
fn the_reason_goes_the_same_way_as_the_spend() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let long = Turn {
        inp: 2_000_000,
        ..PLAIN
    };
    weeks(&app, (4, &[PLAIN; 4]), (1, &[long; 3]));
    let c = change(&app);
    assert_eq!([&c["was"], &c["now"]].map(num), [16.0, 24.0]);
    // that there are fewer messages weighs most, but it is not what raises it
    assert_eq!(c["why"][0]["id"], "msgs");
    assert_eq!(c["cause"], "each message takes more turns");
}

#[test]
fn a_small_difference_has_no_reason() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let longer = Turn {
        inp: 1_030_000,
        ..PLAIN
    };
    weeks(&app, (2, &[PLAIN; 4]), (2, &[longer; 4]));
    let c = change(&app);
    assert_eq!(c["cause"], Value::Null);
    assert!(close(num(&c["why"][0]["cost"]), 0.48), "{c}");
}

#[test]
fn a_reason_that_explains_less_than_half_is_told_with_the_next_one() {
    let _g = lock();
    let longer = Turn {
        inp: 1_400_000,
        ..PLAIN
    };
    let cases = [
        // the messages are 54 % of it, and with a longer context, 38 %
        (PLAIN, ["you send more messages", "mandas más mensajes"]),
        (
            longer,
            [
                "you send more messages and each message takes more turns",
                "mandas más mensajes y cada mensaje necesita más turnos",
            ],
        ),
    ];
    for (turn, causes) in cases {
        let _env = Env::new();
        let app = App::new();
        weeks(&app, (5, &[PLAIN; 10]), (8, &[turn; 24]));
        for (lang, cause) in ["en", "es"].iter().zip(causes) {
            let mut ctx = Ctx::new();
            ctx.set_lang(lang, &app);
            let r = data_by(&app, &ctx, 7, ALL, &app.cut_default(), ALL).unwrap();
            assert_eq!(r["compare"]["change"]["cause"], cause);
        }
    }
}

#[test]
fn the_folders_of_a_repository_count_as_one_place() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"projects": {"The shop": ["/work/shop/"]}}"#,
    )
    .unwrap();
    let app = App::new();
    let home = std::path::Path::new(&env.home);
    let at = |rel: &str| home.join(rel).to_string_lossy().into_owned();
    std::fs::create_dir_all(home.join("dev/api/.git/worktrees/fix")).unwrap();
    std::fs::create_dir_all(home.join("dev/api/web")).unwrap();
    std::fs::create_dir_all(home.join("trees/fix")).unwrap();
    std::fs::create_dir_all(home.join("trees/new")).unwrap();
    std::fs::write(
        home.join("trees/fix/.git"),
        format!("gitdir: {}\n", at("dev/api/.git/worktrees/fix")),
    )
    .unwrap();
    // the way of `git worktree add --relative-paths`
    std::fs::write(
        home.join("trees/new/.git"),
        "gitdir: ../../dev/api/.git/worktrees/new\n",
    )
    .unwrap();
    // one made in WSL and seen from Windows, and the other way round
    for (tree, repo) in [("far", "/srv/api"), ("win", "D:/api")] {
        std::fs::create_dir_all(home.join("trees").join(tree)).unwrap();
        std::fs::write(
            home.join("trees").join(tree).join(".git"),
            format!("gitdir: {repo}/.git/worktrees/{tree}\n"),
        )
        .unwrap();
    }
    let (api, web) = (at("dev/api"), at("dev/api/web"));
    let (tree, new) = (at("trees/fix"), at("trees/new"));
    let (far, win) = (at("trees/far"), at("trees/win"));
    let gone = at("dev/api/.claude/worktrees/merry-otter-1a2b3c");
    let to = |project| Turn { project, ..PLAIN };
    let few = ["/work/a", "/work/b", "/work/c", "/work/d", "/work/e"].map(to);
    weeks(
        &app,
        (1, &[to(&api), to("/work/shop/x")]),
        (
            1,
            &[
                &[to(&api), to(&web), to(&tree), to(&new), to(&gone)][..],
                &[to("/work/shop/y"), to("/work/shop/z"), to("/work/shop/z")],
                &[to(&far), to(&far), to(&win), to(&win)],
                &few,
            ]
            .concat(),
        ),
    );
    let c = change(&app);
    assert_eq!(
        c["where"],
        json!([
            {"folder": "~/dev/api", "was": 4.0, "now": 20.0},
            {"folder": "/srv/api", "was": 0.0, "now": 8.0},
            {"folder": "D:/api", "was": 0.0, "now": 8.0},
            {"folder": "The shop", "was": 4.0, "now": 12.0},
            {"folder": "/work/a", "was": 0.0, "now": 4.0},
        ])
    );
    assert_eq!(c["others"], json!({"n": 4, "was": 0.0, "now": 16.0}));
}

/// VS Code writes it in lower case and the terminal in upper case.
#[test]
fn the_letter_of_the_disk_does_not_split_a_folder() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let to = |project| Turn { project, ..PLAIN };
    weeks(
        &app,
        (1, &[to("d:\\x\\api")]),
        (1, &[to("D:\\x\\api"), to("d:\\x\\api")]),
    );
    assert_eq!(
        change(&app)["where"],
        json!([{"folder": "D:/x/api", "was": 4.0, "now": 8.0}])
    );
}

#[test]
fn the_summary_in_the_terminal_says_it_in_one_sentence() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    weeks(&app, (1, &[PLAIN]), (1, &[PLAIN, PLAIN]));
    let told = |lang: &str| {
        let mut ctx = Ctx::new();
        ctx.set_lang(lang, &app);
        ctx.set_currency("USD", &app);
        let r = data_by(&app, &ctx, 7, ALL, &app.cut_default(), ALL).unwrap();
        serde_json::to_string(&r["insights"]).unwrap()
    };
    let since = app.cut_default();
    let en = told("en");
    assert!(
        en.contains(&format!("Since {since} you spend 4.00 $ more per day (4.00 $ → 8.00 $), mostly because each message takes more turns.")),
        "{en}"
    );
    let es = told("es");
    assert!(
        es.contains(&format!("Desde el {since} gastas 4,00 $ más al día (4,00 $ → 8,00 $), sobre todo porque cada mensaje necesita más turnos.")),
        "{es}"
    );
}

#[test]
fn the_weekly_summary_says_why_it_changed() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let since_monday = today_local().weekday().num_days_from_monday() as i64;
    let monday = today_local() - Duration::days(since_monday + 7);
    let other = Turn {
        project: "/work/other",
        ..PLAIN
    };
    // the Monday before starts the records; that week and the next have two messages
    day(&app, since_monday + 14, 2, &[PLAIN, other]);
    day(&app, since_monday + 5, 2, &[PLAIN, other, other, other]);
    let text = |week, lang: &str, as_json| {
        let mut ctx = Ctx::new();
        ctx.set_lang(lang, &app);
        ctx.set_currency("USD", &app);
        digest(&app, &ctx, week, as_json).unwrap()
    };
    let md = text(monday, "en", false);
    assert!(
        md.contains("## Why it changed\n\n- Turns per message: 1.0 → 2.0 (+8.00 $)\n\nBy folder:\n\n- /work/other: 4.00 $ → 12.00 $ (+8.00 $)\n- /work/demo: 4.00 $ → 4.00 $\n\n"),
        "{md}"
    );
    let md = text(monday, "es", false);
    assert!(
        md.contains("## Por qué ha cambiado\n\n- Turnos por mensaje: 1,0 → 2,0 (+8,00 $)\n\nPor carpeta:\n\n- /work/other: 4,00 $ → 12,00 $ (+8,00 $)\n"),
        "{md}"
    );
    let js: Value = serde_json::from_str(&text(monday, "en", true)).unwrap();
    assert_eq!(
        js["why"][0],
        json!({"reason": "turns", "previous": 1.0, "now": 2.0, "change_usd": 8.0})
    );
    assert_eq!(
        js["folders"][0],
        json!({"folder": "/work/other", "previous_cost_usd": 4.0, "cost_usd": 12.0})
    );
    // the records do not reach the week before the first one
    let first = monday - Duration::days(7);
    assert!(!text(first, "en", false).contains("## Why it changed"));
    let js: Value = serde_json::from_str(&text(first, "en", true)).unwrap();
    assert_eq!(json!([js["why"], js["folders"]]), json!([[], []]));
}

#[test]
fn the_weekly_summary_counts_the_folders_it_does_not_name() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let since_monday = today_local().weekday().num_days_from_monday() as i64;
    let monday = today_local() - Duration::days(since_monday + 7);
    let to = |project| Turn { project, ..PLAIN };
    let all = ["/a", "/b", "/c", "/d", "/e", "/f", "/g"].map(to);
    day(&app, since_monday + 14, 1, &all);
    day(&app, since_monday + 5, 1, &[all, all].concat());
    let text = |lang: &str, as_json| {
        let mut ctx = Ctx::new();
        ctx.set_lang(lang, &app);
        ctx.set_currency("USD", &app);
        digest(&app, &ctx, monday, as_json).unwrap()
    };
    let md = text("en", false);
    assert!(
        md.contains(
            "\n- /e: 4.00 $ → 8.00 $ (+4.00 $)\n- Other folders (2): 8.00 $ → 16.00 $ (+8.00 $)\n\n"
        ),
        "{md}"
    );
    let md = text("es", false);
    assert!(
        md.contains("\n- Otras carpetas (2): 8,00 $ → 16,00 $ (+8,00 $)\n\n"),
        "{md}"
    );
    let js: Value = serde_json::from_str(&text("en", true)).unwrap();
    assert_eq!(
        js["other_folders"],
        json!({"n": 2, "previous_cost_usd": 8.0, "cost_usd": 16.0})
    );
}
