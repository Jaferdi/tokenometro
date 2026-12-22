//! settings.json edits: backup, write aside and swap; one-click recommendations apply/undo.

use crate::config::App;
use crate::db;
use crate::paths::join;
use crate::pyfmt::{
    dumps_ascii, dumps_indent, read_text_strict, text_newlines, val_f, val_i, val_s, Obj,
};
use crate::timeutil;
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Copy)]
pub enum DigMode {
    Get,
    Set,
    Del,
}

/// Recommendations the dashboard can apply itself: always a fixed change decided here, never a value sent by the page.
pub fn apply_map() -> Vec<(&'static str, Vec<(&'static str, Value)>)> {
    vec![
        ("ctx", vec![("autoCompactWindow", val_i(300000))]),
        (
            "subagent-model",
            vec![("env.CLAUDE_CODE_SUBAGENT_MODEL", val_s("sonnet"))],
        ),
        ("ttl-5m", vec![("promptCacheTtl", val_s("5m"))]),
        ("ttl-1h", vec![("promptCacheTtl", val_s("1h"))]),
    ]
}

pub fn apply_items(rid: &str) -> Option<Vec<(&'static str, Value)>> {
    apply_map()
        .into_iter()
        .find(|(id, _)| *id == rid)
        .map(|(_, items)| items)
}

pub fn in_apply(rid: &str) -> bool {
    apply_items(rid).is_some()
}

pub fn absent() -> Value {
    crate::obj! { "__tokenometro__" => val_s("absent") }
}

fn dig_rec(d: &mut Obj, keys: &[&str], value: Option<&Value>, mode: DigMode) -> Value {
    if keys.len() == 1 {
        let last = keys[0];
        return match mode {
            DigMode::Get => d.get(last).cloned().unwrap_or_else(absent),
            DigMode::Set => {
                d.insert(last.to_string(), value.cloned().unwrap_or(Value::Null));
                Value::Null
            }
            DigMode::Del => {
                d.remove(last);
                Value::Null
            }
        };
    }
    let k = keys[0];
    match mode {
        DigMode::Set => {
            if !matches!(d.get(k), Some(Value::Object(_))) {
                d.insert(k.to_string(), Value::Object(Obj::new()));
            }
            match d.get_mut(k) {
                Some(Value::Object(m)) => dig_rec(m, &keys[1..], value, mode),
                _ => Value::Null,
            }
        }
        _ => match d.get_mut(k) {
            Some(Value::Object(m)) => dig_rec(m, &keys[1..], value, mode),
            _ => {
                let mut tmp = Obj::new();
                dig_rec(&mut tmp, &keys[1..], value, mode)
            }
        },
    }
}

/// _dig(d, path, value=None, mode="get").
pub fn dig(d: &mut Obj, path: &str, value: Option<&Value>, mode: DigMode) -> Value {
    let keys: Vec<&str> = path.split('.').collect();
    dig_rec(d, &keys, value, mode)
}

pub fn settings_path(app: &App) -> String {
    join(&app.paths.claude_home, "settings.json")
}

/// Backup name for `path` that never reuses an existing one, so edits within the same second keep each backup.
pub fn unique_backup(path: &str, stamp: &str) -> String {
    let base = format!("{}.bak-tokenometro-{}", path, stamp);
    let mut name = base.clone();
    let mut n = 1;
    while Path::new(&name).exists() {
        name = format!("{}-{}", base, n);
        n += 1;
    }
    name
}

/// Edit ~/.claude/settings.json the safe way: a dated backup first, then write aside and swap.
pub fn change_settings<F: FnOnce(&mut Obj)>(app: &App, edit: F) -> Result<String, String> {
    let path = settings_path(app);
    let p = Path::new(&path);
    let mut s = if p.exists() {
        let text = read_text_strict(p)?;
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => return Err("settings.json is not a JSON object".to_string()),
            Err(e) => return Err(e.to_string()),
        }
    } else {
        Obj::new()
    };
    if !p.exists() {
        // Python only checks isinstance(s, dict) after loading; a missing file starts as {}.
    }
    let mut backup = String::new();
    if p.exists() {
        let now = timeutil::now_local();
        backup = unique_backup(&path, &now.format("%Y%m%d%H%M%S").to_string());
        std::fs::copy(p, &backup).map_err(|e| e.to_string())?;
    }
    edit(&mut s);
    if let Some(parent) = Path::new(&path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = format!("{}.tmp-tokenometro", path);
    let text = format!("{}\n", dumps_indent(&Value::Object(s), 2, false));
    std::fs::write(&tmp, text_newlines(&text).as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(backup)
}

pub fn apply_rec(app: &App, rid: &str) -> Result<(), String> {
    let Some(items) = apply_items(rid) else {
        return Err("this recommendation can't be applied from the dashboard".to_string());
    };
    let _g = app.ingest_lock.lock().unwrap();
    let con = db::connect(app)?;
    if !db::q(&con, "SELECT 1 FROM applied WHERE id=?", &[db::s(rid)])?.is_empty() {
        return Ok(());
    }
    let mut prev = Obj::new();
    let backup = change_settings(app, |s| {
        for (k, v) in &items {
            let old = dig(s, k, None, DigMode::Get);
            prev.insert((*k).to_string(), old);
            dig(s, k, Some(v), DigMode::Set);
        }
    })?;
    let now = timeutil::now_local();
    db::exec(
        &con,
        "INSERT INTO applied(id, at, day, prev, backup) VALUES(?,?,?,?,?)",
        &[
            db::s(rid),
            db::s(&now.format("%Y-%m-%dT%H:%M:%S").to_string()),
            db::s(&now.format("%Y-%m-%d").to_string()),
            db::s(&dumps_ascii(&Value::Object(prev))),
            db::s(&backup),
        ],
    )?;
    Ok(())
}

/// Put back what was there before, key by key, only where the value is still the one we set:
/// anything you changed by hand afterwards is yours and stays.
pub fn undo_rec(app: &App, rid: &str) -> Result<(), String> {
    let _g = app.ingest_lock.lock().unwrap();
    let con = db::connect(app)?;
    let rows = db::q(&con, "SELECT prev FROM applied WHERE id=?", &[db::s(rid)])?;
    let items = apply_items(rid);
    let (Some(row), Some(items)) = (rows.first(), items) else {
        return Err("nothing to undo".to_string());
    };
    let prev_text = row.get("prev").and_then(|v| v.as_str()).unwrap_or("");
    let prev_val: Value = serde_json::from_str(prev_text).map_err(|e| e.to_string())?;
    let prev = match prev_val {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    change_settings(app, |s| {
        for (k, set_val) in &items {
            if dig(s, k, None, DigMode::Get) == *set_val {
                if prev.get(*k) == Some(&absent()) {
                    dig(s, k, None, DigMode::Del);
                } else {
                    let old = prev.get(*k).cloned().unwrap_or(Value::Null);
                    dig(s, k, Some(&old), DigMode::Set);
                }
            }
        }
    })?;
    db::exec(&con, "DELETE FROM applied WHERE id=?", &[db::s(rid)])?;
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: fn(f64) -> Value) {
    let _ = val_f(0.0);
}

#[cfg(test)]
mod backup_tests {
    use super::*;

    #[test]
    fn two_backups_in_the_same_second_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir
            .path()
            .join("settings.json")
            .to_string_lossy()
            .into_owned();
        let stamp = "20260101000000";
        let first = unique_backup(&settings, stamp);
        std::fs::write(&first, "one").unwrap();
        let second = unique_backup(&settings, stamp);
        assert_ne!(first, second);
        std::fs::write(&second, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one");
        assert!(second.contains(".bak-tokenometro-"));
    }
}
