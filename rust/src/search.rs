//! Finding sessions in the whole history by their title, folder, branch or id.
use crate::config::{App, Ctx, ALL, SOURCES};
use crate::data::{add_fit, costliest_sessions, guessed_branches, model_fit, SESSIONS_SHOWN};
use crate::db::{self, s, SqlArg};
use crate::ingest::maybe_ingest;
use crate::prices::{cost_expr_for, cost_terms_for, load_prices};
use crate::pyfmt::*;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// What a session is known by.
#[derive(Default)]
struct Known {
    cost: f64,
    title: String,
    /// Its folders and branches, the costliest first.
    names: Vec<String>,
    has_branch: bool,
}

/// The same for "Facturación" and "facturacion", for `a\b` and `a/b`, and without the user's own folder,
/// which would be in every session.
fn plain(text: &str) -> String {
    static HOME: OnceLock<Regex> = OnceLock::new();
    let home = HOME.get_or_init(|| Regex::new(r"(?m)^(?:[a-z]:)?/(?:home|users)/[^/\n]+").unwrap());
    let text: String = text
        .chars()
        .flat_map(char::to_lowercase)
        // macOS writes the accent of a folder apart from its letter
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            '\\' => '/',
            c => c,
        })
        .collect();
    home.replace_all(&text, "~").into_owned()
}

/// The sessions with every word of `q`: how many, what they cost and the costliest ones, as the list shows them.
pub fn find_sessions(
    app: &App,
    ctx: &Ctx,
    q: &str,
    client: &str,
    src: &str,
) -> Result<Value, String> {
    maybe_ingest(app, 20.0)?;
    let con = db::connect(app)?;
    let prices = load_prices(&app.paths);
    let models = db::models(&con)?;
    let c_expr = cost_expr_for(&prices, &models);
    let mut w = "session IS NOT NULL".to_string();
    let mut a: Vec<SqlArg> = Vec::new();
    if client != ALL {
        w += " AND client = ?";
        a.push(s(client));
    }
    if SOURCES.contains(&src) {
        w += " AND src = ?";
        a.push(s(src));
    }

    let mut known: HashMap<String, Known> = HashMap::new();
    let by_name = format!(
        "SELECT session, project, branch, SUM({c_expr}) cost FROM msgs WHERE {w} \
         GROUP BY session, project, branch ORDER BY cost DESC"
    );
    for r in db::q(&con, &by_name, &a)? {
        let k = known.entry(str_of(&r, "session")).or_default();
        k.cost += f_of(&r, "cost");
        k.names.push(str_of(&r, "project"));
        let branch = str_of(&r, "branch");
        if !["", "HEAD"].contains(&branch.as_str()) {
            k.names.push(branch);
            k.has_branch = true;
        }
    }
    for r in db::q(&con, "SELECT session, title FROM titles", &[])? {
        if let Some(k) = known.get_mut(&str_of(&r, "session")) {
            k.title = str_of(&r, "title");
        }
    }
    let without: Vec<Value> = known
        .iter()
        .filter(|(_, k)| !k.has_branch)
        .map(|(id, _)| val_s(id))
        .collect();
    for (id, (branch, _)) in guessed_branches(&con, &without)? {
        known.entry(id).or_default().names.push(branch);
    }

    let q = plain(q);
    let words: Vec<&str> = q.split_whitespace().collect();
    known.retain(|id, k| {
        let text = plain(&format!("{id}\n{}\n{}", k.title, k.names.join("\n")));
        words.iter().all(|word| text.contains(word))
    });
    let mut found: Vec<(&String, f64)> = known.iter().map(|(id, k)| (id, k.cost)).collect();
    found.sort_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(y.0)));
    let (total, cost) = (found.len(), found.iter().map(|x| x.1).sum::<f64>());
    found.truncate(SESSIONS_SHOWN);

    let ids: Vec<&String> = found.iter().map(|x| x.0).collect();
    w += " AND session IN (SELECT value FROM json_each(?))";
    a.push(s(&json!(ids).to_string()));
    let terms: Obj = cost_terms_for(&prices, &models)
        .into_iter()
        .map(|(k, v)| (k, val_s(&v)))
        .collect();
    let mut sessions = costliest_sessions(&con, &c_expr, &terms, &w, &a, "")?;
    let claude = format!("{w} AND src = 'claude'");
    let fits = model_fit(&con, ctx, app, &claude, &a, &c_expr, &prices)?;
    add_fit(&mut sessions, &fits);
    // a word found in a branch, or in a folder that is not the main one, is not in the row: say where it was
    for x in &mut sessions {
        let id = str_of(x, "session");
        let k = &known[&id];
        let row = plain(&format!("{id}\n{}\n{}", k.title, str_of(x, "project")));
        let mut also: Vec<&String> = Vec::new();
        for word in words.iter().filter(|word| !row.contains(**word)) {
            let name = k.names.iter().find(|name| plain(name).contains(word));
            also.extend(name.filter(|name| !also.contains(name)));
        }
        x.insert("also".to_string(), json!(also));
    }
    Ok(json!({"total": total, "cost": cost, "sessions": sessions}))
}
