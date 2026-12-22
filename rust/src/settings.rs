//! settings.json edits: backup, write aside and swap; one-click recommendations apply/undo.

use crate::config::App;
use crate::db;
use crate::pyfmt::{dumps_ascii, dumps_indent, read_text_strict, text_newlines, val_i, val_s, Obj};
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

/// Whether what was applied is still what settings.json says. Unreadable settings prove nothing.
pub fn in_force(app: &App, rid: &str) -> bool {
    let (Some(items), Ok(mut st)) = (apply_items(rid), read_settings(&app.paths.settings)) else {
        return true;
    };
    items
        .iter()
        .all(|(k, v)| dig(&mut st, k, None, DigMode::Get) == *v)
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
                d.shift_remove(last);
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
            Some(Value::Object(m)) => {
                let del = matches!(mode, DigMode::Del);
                let out = dig_rec(m, &keys[1..], value, mode);
                if del && m.is_empty() {
                    d.shift_remove(k);
                }
                out
            }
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
    app.paths.settings.clone()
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

/// settings.json as an object. A missing or blank file is {}; Windows tools add a byte order mark.
pub fn read_settings(path: &str) -> Result<Obj, String> {
    let p = Path::new(path);
    if !p.exists() {
        return Ok(Obj::new());
    }
    let text = read_text_strict(p)?;
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Obj::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err("settings.json is not a JSON object".to_string()),
        Err(e) => Err(format!("settings.json: {e}")),
    }
}

fn in_style_of(old: &str, json: &str) -> String {
    let unit = old
        .lines()
        .map(|l| &l[..l.len() - l.trim_start_matches([' ', '\t']).len()])
        .find(|indent| !indent.is_empty())
        .unwrap_or("  ");
    let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
    json.lines()
        .map(|l| {
            let body = l.trim_start_matches(' ');
            format!("{}{body}{eol}", unit.repeat((l.len() - body.len()) / 2))
        })
        .collect()
}

/// Write aside and swap. A symlinked settings.json (dotfiles) stays a link, and the file keeps its
/// permissions: it can hold API keys.
pub fn write_settings(path: &str, s: &Obj) -> Result<(), String> {
    let link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let target = if link {
        std::fs::canonicalize(path).map_err(|e| e.to_string())?
    } else {
        std::path::PathBuf::from(path)
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut tmp = target.clone().into_os_string();
    tmp.push(".tmp-tokenometro");
    let tmp = std::path::PathBuf::from(tmp);
    let old = std::fs::read_to_string(&target).unwrap_or_default();
    let text = in_style_of(&old, &dumps_indent(&Value::Object(s.clone()), 2, false));
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&tmp)?
            .write_all(text_newlines(&text).as_bytes())?;
        if let Ok(md) = std::fs::metadata(&target) {
            std::fs::set_permissions(&tmp, md.permissions())?;
        }
        std::fs::rename(&tmp, &target)
    })();
    if written.is_err() {
        // it holds a copy of the whole configuration
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(|e| e.to_string())
}

/// Keep the oldest backup (the only one from before Tokenometro) and the newest `keep`.
pub fn prune_backups(settings: &str, prefix: &str, keep: usize) {
    let path = Path::new(settings);
    let Some(parent) = path.parent() else { return };
    let name = path
        .file_name()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = format!("{name}.{prefix}");
    let Ok(rd) = std::fs::read_dir(parent) else {
        return;
    };
    let mut olds: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        // the date follows the prefix, so "bak-tokenometro-" does not take the "rec-" ones
        .filter(|n| {
            n.strip_prefix(&base)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .collect();
    olds.sort();
    for f in olds
        .iter()
        .skip(1)
        .take(olds.len().saturating_sub(keep + 1))
    {
        let _ = std::fs::remove_file(parent.join(f));
    }
}

/// Edit settings.json the safe way: a dated backup first, then write aside and swap.
pub fn change_settings<F: FnOnce(&mut Obj)>(app: &App, edit: F) -> Result<String, String> {
    change_settings_at(&settings_path(app), edit)
}

fn change_settings_at<F: FnOnce(&mut Obj)>(path: &str, edit: F) -> Result<String, String> {
    let path = path.to_string();
    let before = read_settings(&path)?;
    let mut s = before.clone();
    edit(&mut s);
    if s == before {
        return Ok(String::new());
    }
    let mut backup = String::new();
    if Path::new(&path).exists() {
        let now = timeutil::now_local().format("%Y%m%d%H%M%S").to_string();
        backup = unique_backup(&path, &format!("rec-{now}"));
        std::fs::copy(&path, &backup).map_err(|e| e.to_string())?;
        prune_backups(&path, "bak-tokenometro-rec-", 5);
    }
    write_settings(&path, &s)?;
    Ok(backup)
}

pub fn apply_rec(app: &App, rid: &str) -> Result<(), String> {
    let Some(items) = apply_items(rid) else {
        return Err("this recommendation can't be applied from the dashboard".to_string());
    };
    let _g = app.ingest_lock.lock().unwrap();
    let con = db::connect(app)?;
    let rows = db::q(
        &con,
        "SELECT settings FROM applied WHERE id=?",
        &[db::s(rid)],
    )?;
    if let Some(row) = rows.first() {
        let other = row.get("settings").and_then(Value::as_str);
        if let Some(other) = other.filter(|p| *p != settings_path(app) && Path::new(p).exists()) {
            return Err(format!(
                "settings.json: already applied in {other}; undo it first"
            ));
        }
        if in_force(app, rid) {
            return Ok(());
        }
        // removed by hand since: applying again starts over from what there is now
        db::exec(&con, "DELETE FROM applied WHERE id=?", &[db::s(rid)])?;
    }
    let mut prev = Obj::new();
    // the two TTL cards write the same key: applying one closes the other and keeps the value
    // from before both
    let twin = match rid {
        "ttl-5m" => Some("ttl-1h"),
        "ttl-1h" => Some("ttl-5m"),
        _ => None,
    };
    let mut before_both = None;
    if let Some(twin) = twin {
        before_both = db::q(&con, "SELECT prev FROM applied WHERE id=?", &[db::s(twin)])?
            .first()
            .and_then(|r| r.get("prev").and_then(Value::as_str).map(str::to_string));
    }
    // what the card being closed has saved so far stays saved
    let twin_saved = match twin {
        Some(twin) => crate::recs::savings(&con, &[])?["items"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["id"] == twin))
            .and_then(|x| x["total"].as_f64())
            .filter(|t| *t > 0.0),
        None => None,
    };
    let tx = con.unchecked_transaction().map_err(db::err_str)?;
    let now = timeutil::now_local();
    db::exec(
        &con,
        "INSERT INTO applied(id, at, day, settings) VALUES(?,?,?,?)",
        &[
            db::s(rid),
            db::s(&now.format("%Y-%m-%dT%H:%M:%S").to_string()),
            db::s(&now.format("%Y-%m-%d").to_string()),
            db::s(&settings_path(app)),
        ],
    )?;
    let backup = change_settings(app, |s| {
        for (k, v) in &items {
            let old = dig(s, k, None, DigMode::Get);
            prev.insert((*k).to_string(), old);
            dig(s, k, Some(v), DigMode::Set);
        }
    })?;
    db::exec(
        &con,
        "UPDATE applied SET prev=?, backup=? WHERE id=?",
        &[
            db::s(
                before_both
                    .as_deref()
                    .unwrap_or(&dumps_ascii(&Value::Object(prev))),
            ),
            db::s(&backup),
            db::s(rid),
        ],
    )?;
    if let Some(twin) = twin {
        if let Some(total) = twin_saved {
            db::exec(
                &con,
                "INSERT INTO closed_savings(id, day, total) VALUES(?,?,?)",
                &[
                    db::s(twin),
                    db::s(&now.format("%Y-%m-%d").to_string()),
                    db::f(total),
                ],
            )?;
        }
        db::exec(&con, "DELETE FROM applied WHERE id=?", &[db::s(twin)])?;
    }
    tx.commit().map_err(db::err_str)?;
    Ok(())
}

/// Put back what was there before, key by key, only where the value is still the one we set:
/// anything you changed by hand afterwards is yours and stays.
pub fn undo_rec(app: &App, rid: &str) -> Result<(), String> {
    let _g = app.ingest_lock.lock().unwrap();
    let con = db::connect(app)?;
    let rows = db::q(
        &con,
        "SELECT prev, settings FROM applied WHERE id=?",
        &[db::s(rid)],
    )?;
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
    let kept = row.get("settings").and_then(Value::as_str);
    if let Some(gone) = kept.filter(|p| !Path::new(p).exists()) {
        return Err(format!(
            "settings.json: {gone}, where this was applied, is not there"
        ));
    }
    let path = kept.map_or_else(|| settings_path(app), str::to_string);
    change_settings_at(&path, |s| {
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
