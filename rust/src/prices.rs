//! prices.json + prices.local.json, LiteLLM prices and the cost SQL expressions.

use crate::paths::{tenv, Paths};
use crate::pyfmt::{
    dumps_ascii, num_f, py_str_value, py_truthy, round_n, small_json, user_json, val_f, val_i,
    val_s, Obj,
};
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub const PRICE_FIELDS: [&str; 5] = [
    "input",
    "output",
    "cache_read",
    "cache_write_5m",
    "cache_write_1h",
];

/// prices.json with prices.local.json on top, field by field: the user gives only what differs from ours.
pub fn own_prices(paths: &Paths) -> Obj {
    // without the file (a bare executable) or with a broken one, the prices built into it still apply
    let mut p: Obj =
        user_json(std::path::Path::new(&paths.prices)).unwrap_or_else(
            || match serde_json::from_str(crate::start::PRICES) {
                Ok(Value::Object(m)) => m,
                _ => Obj::new(),
            },
        );
    let local: Obj = user_json(std::path::Path::new(&paths.prices_local)).unwrap_or_default();
    let ours = p.clone();
    let name_re = name_regex();
    for (k, v) in local {
        if k == "_note" {
            continue;
        }
        let mut v = v;
        if k == "_currency" {
            // only an object with usable values may change the block we ship
            let Value::Object(fields) = &v else { continue };
            let mut clean = fields.clone();
            if clean
                .get("eur_per_usd")
                .is_some_and(|x| !py_float(x).is_some_and(|n| n > 0.0))
            {
                clean.remove("eur_per_usd");
            }
            v = Value::Object(clean);
        } else if !k.starts_with('_') || k == "_default" {
            // hand-written and put into the cost SQL: only safe names and numbers, the rest is left at our price
            if !v.is_object() || !(k == "_default" || name_re.is_match(&k)) {
                continue;
            }
            if let Value::Object(fields) = &v {
                let mut clean = Obj::new();
                for (f, x) in fields {
                    if let Some(n) = x.as_f64() {
                        if x.is_number() && n >= 0.0 {
                            clean.insert(f.clone(), x.clone());
                        }
                    }
                }
                // an entry with nothing usable must not count as priced
                if clean.is_empty() {
                    continue;
                }
                v = Value::Object(clean);
            }
        }
        let base = match ours.get(&k) {
            Some(x) => Some(x),
            // a dated id takes what it omits from its base model, not from _default
            None if !k.starts_with('_') => ours
                .iter()
                .filter(|(m, _)| !m.starts_with('_') && model_matches(&k, m))
                .max_by_key(|(m, _)| m.len())
                .map(|(_, x)| x),
            None => None,
        };
        let merged = match (base, v) {
            (Some(Value::Object(old)), Value::Object(new)) => {
                let mut m = old.clone();
                for (fk, fv) in new {
                    m.insert(fk, fv);
                }
                Value::Object(m)
            }
            (_, v) => v,
        };
        p.insert(k, merged);
    }
    p
}

/// Whether the price entry `key` applies to the model id. A date or a provider suffix may follow the
/// key, another version number may not: claude-opus-5 is not the price of claude-opus-5-6.
pub fn model_matches(model: &str, key: &str) -> bool {
    let version_follows = |rest: &str| {
        let b = rest.as_bytes();
        match b.first() {
            Some(c) if c.is_ascii_digit() => true,
            Some(b'-' | b'.') => {
                let n = b[1..].iter().take_while(|c| c.is_ascii_digit()).count();
                n == 1 || n == 2
            }
            _ => false,
        }
    };
    !key.is_empty()
        && model.contains(key)
        && !model
            .match_indices(key)
            .any(|(i, _)| version_follows(&model[i + key.len()..]))
}

/// model_matches as an SQL condition. GLOB is case-sensitive and the names allow none of its wildcards.
fn sql_match(column: &str, key: &str) -> String {
    let no = [
        "[0-9]*",
        "[-.][0-9]",
        "[-.][0-9][^0-9]*",
        "[-.][0-9][0-9]",
        "[-.][0-9][0-9][^0-9]*",
    ]
    .map(|tail| format!("{column} NOT GLOB '*{key}{tail}'"))
    .join(" AND ");
    format!("{column} GLOB '*{key}*' AND {no}")
}

fn name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9._:/@-]{1,80}\z").unwrap())
}

fn model_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9.-]{0,63}\z").unwrap())
}

pub fn valid_prices(models: &Value) -> Obj {
    let mut out = Obj::new();
    let Value::Object(models) = models else {
        return out;
    };
    let re = model_regex();
    for (k, v) in models {
        if !re.is_match(k) {
            continue;
        }
        let Value::Object(v) = v else { continue };
        let mut ok = true;
        for f in PRICE_FIELDS {
            match v.get(f) {
                Some(x) if x.is_number() => {
                    let n = x.as_f64().unwrap_or(-1.0);
                    if !(0.0..10000.0).contains(&n) {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let mut entry = Obj::new();
        for f in PRICE_FIELDS {
            let x = v.get(f).and_then(|x| x.as_f64()).unwrap_or(0.0);
            entry.insert(f.to_string(), val_f(x));
        }
        out.insert(k.clone(), Value::Object(entry));
    }
    out
}

pub fn py_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// LiteLLM's Anthropic, OpenAI and OpenCode Go entries in our units (USD per million tokens). Missing cache prices
/// follow each provider's rule: Anthropic reads at 0.1x, writes 5 minutes at 1.25x and 1 hour at 2x of input; OpenAI
/// reads at 0.1x and charges nothing extra for writing, and OpenCode Go is taken the same way. A model that its maker
/// also lists keeps the maker's price.
pub fn from_litellm(raw: &Value) -> Obj {
    let mut out = Obj::new();
    let Value::Object(raw) = raw else { return out };
    for (k, v) in raw {
        let Value::Object(v) = v else { continue };
        let (name, w5, w1) = match v.get("litellm_provider").and_then(|x| x.as_str()) {
            Some("anthropic") => (k.as_str(), 1.25, 2.0),
            Some("openai") => (k.as_str(), 1.0, 1.0),
            Some("opencode_go") => (k.strip_prefix("opencode_go/").unwrap_or(k), 1.0, 1.0),
            _ => continue,
        };
        let maker = raw.get(name).and_then(|x| x.get("litellm_provider"));
        if name != k && maker.is_some_and(|m| m == "anthropic" || m == "openai") {
            continue;
        }
        let inp_v = match v.get("input_cost_per_token") {
            Some(x) => match py_float(x) {
                Some(f) => f,
                None => continue,
            },
            None => continue,
        };
        let inp = inp_v * 1e6;
        let out_v = match v.get("output_cost_per_token") {
            Some(x) => match py_float(x) {
                Some(f) => f,
                None => continue,
            },
            None => continue,
        };
        let get_or = |key: &str, default: f64| -> Option<f64> {
            match v.get(key) {
                None | Some(Value::Null) => Some(default),
                Some(x) => py_float(x),
            }
        };
        let cr = match get_or("cache_read_input_token_cost", inp / 1e7) {
            Some(x) => x * 1e6,
            None => continue,
        };
        let cw5 = match get_or("cache_creation_input_token_cost", inp * w5 / 1e6) {
            Some(x) => x * 1e6,
            None => continue,
        };
        let cw1h = match get_or("cache_creation_input_token_cost_above_1hr", inp * w1 / 1e6) {
            Some(x) => x * 1e6,
            None => continue,
        };
        let entry = obj_values([
            ("input", inp),
            ("output", out_v * 1e6),
            ("cache_read", cr),
            ("cache_write_5m", cw5),
            ("cache_write_1h", cw1h),
        ]);
        let mut rounded = Obj::new();
        for f in PRICE_FIELDS {
            let x = entry.get(f).and_then(|x| x.as_f64()).unwrap_or(0.0);
            rounded.insert(f.to_string(), val_f(round_n(x, 6)));
        }
        out.insert(name.to_string(), Value::Object(rounded));
    }
    valid_prices(&Value::Object(out))
}

fn obj_values<const N: usize>(pairs: [(&str, f64); N]) -> Obj {
    let mut m = Obj::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), val_f(v));
    }
    m
}

/// Our prices (own_prices), plus LiteLLM's price for models they do not have. Ours always win.
pub fn load_prices(paths: &Paths) -> Obj {
    let mut p = own_prices(paths);
    let ours = p.clone();
    if tenv("PRICE_REFRESH", "1") != "0" {
        let c = small_json(std::path::Path::new(&paths.litellm_file));
        let models = c.get("models").cloned().unwrap_or(Value::Null);
        for (k, v) in valid_prices(&models) {
            // "ours always win", also over a dated id of one of our models
            if !ours
                .keys()
                .any(|own| !own.starts_with('_') && model_matches(&k, own))
            {
                p.insert(k.clone(), v);
                if !matches!(p.get("_sources"), Some(Value::Object(_))) {
                    p.insert("_sources".to_string(), Value::Object(Obj::new()));
                }
                if let Some(Value::Object(src)) = p.get_mut("_sources") {
                    src.insert(k, val_s("litellm"));
                }
            }
        }
    }
    p
}

/// Returns (rate, default code, date).
pub fn currency_cfg(paths: &Paths) -> (f64, String, String) {
    let prices = load_prices(paths);
    let empty = Obj::new();
    let m = match prices.get("_currency") {
        Some(Value::Object(m)) => m,
        _ => &empty,
    };
    let raw_rate = match m.get("eur_per_usd") {
        Some(v) if py_truthy(v) => v.clone(),
        _ => val_i(0),
    };
    let rate = py_float(&raw_rate).unwrap_or(0.0);
    let env_cur = std::env::var("TOKENOMETRO_CURRENCY")
        .ok()
        .filter(|s| !s.is_empty());
    let cur_val = if let Some(c) = env_cur {
        Value::String(c)
    } else if let Some(v) = m.get("default").filter(|v| py_truthy(v)) {
        v.clone()
    } else {
        val_s("USD")
    };
    let default = py_str_value(&cur_val).to_uppercase();
    let code = if (default == "USD" || default == "EUR") && (default == "USD" || rate > 0.0) {
        default
    } else {
        "USD".to_string()
    };
    let date = match m.get("date") {
        Some(v) if py_truthy(v) => py_str_value(v),
        _ => String::new(),
    };
    (rate, code, date)
}

fn price_field(p: &Obj, f: &str) -> String {
    match p.get(f) {
        Some(v) => py_str_value(v),
        None => "None".to_string(),
    }
}

/// _default completed with the built-in values, so no field is ever missing.
fn full_default(prices: &Obj) -> Obj {
    let mut default = Obj::new();
    default.insert("input".to_string(), val_i(4));
    default.insert("output".to_string(), val_i(20));
    default.insert("cache_read".to_string(), val_f(0.2));
    default.insert("cache_write_5m".to_string(), val_i(5));
    default.insert("cache_write_1h".to_string(), val_i(8));
    if let Some(Value::Object(d)) = prices.get("_default") {
        for (k, v) in d {
            default.insert(k.clone(), v.clone());
        }
    }
    default
}

/// SQL expressions for the equivalent USD cost per token type, by model.
pub fn cost_terms(prices: &Obj) -> Vec<(String, String)> {
    cost_terms_for(prices, &[])
}

/// A model without a price here costs what its agent wrote down (`usd`), if it did.
pub fn cost_terms_for(prices: &Obj, known: &[String]) -> Vec<(String, String)> {
    let lookup = price_of(prices);
    let PriceLookup { models, default } = price_of(prices);

    let inp = |p: &Obj| format!("inp*{}", price_field(p, "input"));
    let out = |p: &Obj| format!("out*{}", price_field(p, "output"));
    let cr = |p: &Obj| format!("cr*{}", price_field(p, "cache_read"));
    let cw = |p: &Obj| {
        format!(
            "(cw5*{} + cw1h*{})",
            price_field(p, "cache_write_5m"),
            price_field(p, "cache_write_1h")
        )
    };
    let fields: [(&str, &dyn Fn(&Obj) -> String); 4] =
        [("inp", &inp), ("out", &out), ("cr", &cr), ("cw", &cw)];
    // price first: "out*" and the like are replaced in a term to cost only a part of it
    let whole = [
        ("inp", "input"),
        ("out", "output"),
        ("cr", "cache_read"),
        ("cw5", "cache_write_5m"),
        ("cw1h", "cache_write_1h"),
    ]
    .map(|(column, field)| format!("{}*{column}", price_field(&default, field)))
    .join("+");
    // the recorded cost is a single figure, shared out among the token types as the default price does
    let unknown = |v: String| {
        format!("CASE WHEN usd IS NULL THEN {v} ELSE {v}*usd*1e6/MAX({whole},1e-9) END")
    };
    let mut terms = Vec::new();
    for (k, func) in fields {
        let whens = models
            .iter()
            .map(|(m, p)| format!("WHEN {} THEN {}", sql_match("model", m), func(p)))
            .collect::<Vec<_>>()
            .join(" ");
        // SQLite rejects a CASE without any WHEN
        let value = if models.is_empty() {
            unknown(func(&default))
        } else {
            format!("CASE {} ELSE {} END", whens, unknown(func(&default)))
        };
        let mut same: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for m in known {
            let quoted = format!("'{}'", m.replace('\'', "''"));
            let cost = lookup.find(m).map_or_else(|| unknown(func(&default)), func);
            same.entry(cost).or_default().push(quoted);
        }
        let value = if same.is_empty() {
            value
        } else {
            let fast = same
                .iter()
                .map(|(v, names)| format!("WHEN model IN ({}) THEN {v}", names.join(",")))
                .collect::<Vec<_>>()
                .join(" ");
            format!("CASE {fast} ELSE {value} END")
        };
        terms.push((k.to_string(), format!("(({})/1e6)", value)));
    }
    terms
}

pub fn cost_expr(prices: &Obj) -> String {
    cost_expr_for(prices, &[])
}

/// `known`: the models in the database, whose price is settled here once instead of on every row.
pub fn cost_expr_for(prices: &Obj, known: &[String]) -> String {
    format!(
        "({})",
        cost_terms_for(prices, known)
            .into_iter()
            .map(|(_, v)| v)
            .collect::<Vec<_>>()
            .join(" + ")
    )
}

/// A cost expression for a query where the model column needs its table name. Only the column is
/// renamed: a price name may itself contain "model".
pub fn qualify(expr: &str, column: &str) -> String {
    expr.replace("model IN (", &format!("{column} IN ("))
        .replace("model GLOB", &format!("{column} GLOB"))
        .replace("model NOT GLOB", &format!("{column} NOT GLOB"))
}

pub struct PriceLookup {
    models: Vec<(String, Obj)>,
    default: Obj,
}

impl PriceLookup {
    fn find(&self, model: &str) -> Option<&Obj> {
        self.models
            .iter()
            .find(|(m, _)| model_matches(model, m))
            .map(|(_, p)| p)
    }

    pub fn get(&self, model: &str) -> &Obj {
        self.find(model).unwrap_or(&self.default)
    }
}

/// Per-model price lookup in Rust, with the same matching as cost_terms (longest name first).
pub fn price_of(prices: &Obj) -> PriceLookup {
    let default = full_default(prices);
    let mut models: Vec<(String, Obj)> = Vec::new();
    for (m, p) in prices {
        if m.starts_with('_') {
            continue;
        }
        if let Value::Object(p) = p {
            let mut merged = default.clone();
            for (k, v) in p {
                merged.insert(k.clone(), v.clone());
            }
            models.push((m.clone(), merged));
        }
    }
    models.sort_by_key(|x| std::cmp::Reverse(x.0.chars().count()));
    PriceLookup { models, default }
}

/// The tokenizer introduced with Claude Opus 4.7 gives about 2.5 characters per token; 4 before it
/// (and for the other providers). Only sizes are estimated with this: costs come from the real tokens.
pub fn chars_per_token(model: &str) -> f64 {
    static VERSION: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let version = VERSION.get_or_init(|| {
        regex::Regex::new(r"(?:opus|sonnet|haiku)-(\d)(?:-(\d))?(?:\D|$)").unwrap()
    });
    let number = |c: &regex::Captures, i| c.get(i).map_or(0, |m| m.as_str().parse().unwrap_or(0));
    let new = model.contains("fable")
        || model.contains("mythos")
        || version
            .captures(model)
            .is_some_and(|c| (number(&c, 1), number(&c, 2)) >= (4u8, 7u8));
    if new {
        2.5
    } else {
        4.0
    }
}

pub fn price_f(p: &Obj, field: &str) -> f64 {
    p.get(field).and_then(num_f).unwrap_or(0.0)
}

/// Models with no entry in prices.json: they are being valued at _default. Returns indices into `models`.
pub fn unpriced_indices(models: &[Obj], prices: &Obj) -> Vec<usize> {
    let keys: Vec<&String> = prices.keys().filter(|k| !k.starts_with('_')).collect();
    let mut out = Vec::new();
    for (idx, m) in models.iter().enumerate() {
        let name = match m.get("model") {
            Some(Value::String(x)) => Some(x.clone()),
            Some(Value::Null) | None => None,
            Some(other) => Some(py_str_value(other)),
        };
        let Some(name) = name else { continue };
        if name.is_empty() || name == "?" {
            continue;
        }
        if !keys.iter().any(|k| model_matches(&name, k)) {
            out.push(idx);
        }
    }
    out
}

/// Of those, the ones really valued at _default: `guessed` counts the requests that came without a cost.
pub fn guessed_indices(models: &[Obj], prices: &Obj) -> Vec<usize> {
    let mut out = unpriced_indices(models, prices);
    out.retain(|i| models[*i].get("guessed").and_then(Value::as_i64) != Some(0));
    out
}

#[allow(dead_code)]
pub fn debug_prices(p: &Obj) -> String {
    dumps_ascii(&Value::Object(p.clone()))
}
