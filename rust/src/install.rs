//! Installer: copies the executable and docs to the data folder, updates prices.json, edits settings.json.

use crate::config::App;
use crate::obj;
use crate::paths::{self, join};
use crate::pyfmt::*;
use crate::start;
use crate::timeutil;
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub fn q(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "/"))
}

fn py_ours_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"tokenometro[/\\](start\.(?:sh|py)|statusline\.py)"?(?:\s|$)"#).unwrap()
    })
}

fn rust_ours_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|[/\\"'\s])tokenometro(?:\.exe)?["']?\s+(?:start|statusline)(?:\s|$)"#)
            .unwrap()
    })
}

/// Any hook or statusLine that runs one of ours is ours: the Python hooks (start.sh, start.py,
/// statusline.py) and the Rust executable (`tokenometro start` / `tokenometro statusline`).
pub fn is_ours_command(command: &str) -> bool {
    py_ours_re().is_match(command) || rust_ours_re().is_match(command)
}

fn ours(h: &Value) -> bool {
    match h {
        Value::Object(m) => m
            .get("command")
            .and_then(|c| c.as_str())
            .map(is_ours_command)
            .unwrap_or(false),
        _ => false,
    }
}

fn ours_alone(h: &Value) -> bool {
    ours(h)
        && h.get("command")
            .and_then(|c| c.as_str())
            .map(|c| !c.contains('|'))
            .unwrap_or(false)
}

fn settings_path() -> String {
    let home = paths::home_dir();
    let env = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
    let first = env.split(',').next().unwrap_or("").trim().to_string();
    let base = if first.is_empty() {
        join(&home, ".claude")
    } else {
        paths::expanduser(&first, &home)
    };
    join(&base, "settings.json")
}

pub fn commands(port: &str) -> (String, String) {
    let exe = start::exe_name();
    let (mut hook, status) = if cfg!(windows) {
        let py = q(&join(&start::data_dir(), &exe));
        (format!("{} start", py), format!("{} statusline", py))
    } else {
        let base = format!("\"$HOME/.local/share/tokenometro/{}\"", exe);
        (format!("{} start", base), format!("{} statusline", base))
    };
    if port != "7878" {
        hook.push_str(&format!(" --port {}", port));
    }
    (hook, status)
}

fn uninstall_command() -> String {
    let exe = start::exe_name();
    if cfg!(windows) {
        format!("{} uninstall", q(&join(&start::data_dir(), &exe)))
    } else {
        format!("\"$HOME/.local/share/tokenometro/{}\" uninstall", exe)
    }
}

/// Keep only the newest backups of settings.json: one per install would pile up in ~/.claude forever.
fn prune_backups(settings: &str, keep: usize) {
    let path = std::path::Path::new(settings);
    let parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let base = format!(
        "{}.bak-tokenometro-",
        path.file_name()
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    let Ok(rd) = std::fs::read_dir(&parent) else {
        return;
    };
    let mut olds: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&base) {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    olds.sort();
    if olds.len() > keep {
        for f in &olds[..olds.len() - keep] {
            let _ = std::fs::remove_file(parent.join(f));
        }
    }
}

/// mode add|remove. Returns "statusline-taken" if the user already has another statusLine.
pub fn edit_settings(mode: &str, with_status: bool, port: &str) -> Result<Option<String>, String> {
    let settings = settings_path();
    let sp = std::path::Path::new(&settings);
    if mode == "remove" && !sp.exists() {
        return Ok(None);
    }
    if let Some(parent) = sp.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut s = Obj::new();
    if sp.exists() {
        let text = read_text_strict(sp)?;
        s = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => return Err("settings.json is not a JSON object".to_string()),
            Err(e) => return Err(e.to_string()),
        };
        let now = timeutil::now_local().format("%Y%m%d%H%M%S").to_string();
        let backup = format!("{}.bak-tokenometro-{}", settings, now);
        std::fs::copy(sp, &backup).map_err(|e| e.to_string())?;
        prune_backups(&settings, 3);
    }
    let (hook, status) = commands(port);
    if !matches!(s.get("hooks"), Some(Value::Object(_))) {
        s.insert("hooks".to_string(), Value::Object(Obj::new()));
    }
    {
        let hooks = match s.get_mut("hooks") {
            Some(Value::Object(m)) => m,
            _ => return Err("codes".to_string()),
        };
        let mut ss: Vec<Value> = match hooks.get("SessionStart") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        for e in ss.iter_mut() {
            if let Value::Object(em) = e {
                if let Some(Value::Array(hs)) = em.get_mut("hooks") {
                    hs.retain(|h| !ours(h));
                }
            }
        }
        ss.retain(|e| match e {
            Value::Object(m) => match m.get("hooks") {
                None => true,
                Some(v) => py_truthy(v),
            },
            _ => true,
        });
        if mode == "add" {
            ss.push(obj! {
                "matcher" => val_s("startup|resume"),
                "hooks" => Value::Array(vec![obj! {
                    "type" => val_s("command"),
                    "command" => val_s(&hook),
                    "timeout" => val_i(5),
                }]),
            });
        }
        if ss.is_empty() {
            hooks.remove("SessionStart");
        } else {
            hooks.insert("SessionStart".to_string(), Value::Array(ss));
        }
        if hooks.is_empty() {
            s.remove("hooks");
        }
    }
    let mut msg: Option<String> = None;
    let cur = match s.get("statusLine") {
        Some(Value::Object(m)) => Some(Value::Object(m.clone())),
        _ => None,
    };
    let mine = match &cur {
        None => true,
        Some(c) => ours_alone(c),
    };
    if with_status && mode == "add" {
        if mine {
            s.insert(
                "statusLine".to_string(),
                obj! {"type" => val_s("command"), "command" => val_s(&status)},
            );
        } else if let Some(c) = &cur {
            if !ours(c) {
                msg = Some("statusline-taken".to_string());
            }
        }
    }
    if mode == "remove" {
        if let Some(c) = &cur {
            if ours_alone(c) {
                s.remove("statusLine");
            }
        }
    }
    let text = format!("{}\n", dumps_indent(&Value::Object(s), 2, false));
    let tmp = format!("{}.tmp-tokenometro", settings);
    std::fs::write(&tmp, text_newlines(&text).as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &settings).map_err(|e| e.to_string())?;
    Ok(msg)
}

fn realpath(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string())
}

fn expand_script(path: &str, home: &str) -> String {
    let p = path.replace("${HOME}", home).replace("$HOME", home);
    paths::expanduser(&p, home)
}

/// An unquoted path in a hook may contain spaces (`C:\Users\Ana Pérez\...\start.py`), so the last
/// whitespace is not its start. Scan back over the space-separated chunks and take the leftmost one
/// that begins like a path (drive, root, `~`, `$HOME`, `./`), stopping at the interpreter before it.
fn looks_like_path_start(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with('/')
        || s.starts_with("\\\\")
        || s.starts_with("~/")
        || s.starts_with("~\\")
        || s.starts_with("$HOME/")
        || s.starts_with("$HOME\\")
        || s.starts_with("${HOME}/")
        || s.starts_with("${HOME}\\")
        || s.starts_with("./")
        || s.starts_with("../")
}

fn path_start(before: &str, last_ws: Option<usize>) -> usize {
    let mut ws = last_ws;
    while let Some(w) = ws {
        if looks_like_path_start(&before[w + 1..]) {
            return w + 1;
        }
        ws = before[..w].rfind(char::is_whitespace);
    }
    if looks_like_path_start(before) {
        0
    } else {
        last_ws.map(|w| w + 1).unwrap_or(0)
    }
}

/// Index of the opening quote of the path, if it is quoted. The path may contain spaces and its
/// closing quote is after `start.py` (not in `before`), so the opening quote is an odd one and sits
/// at the start or after whitespace (a quote inside a name, as in O'Brien, is not an opening quote).
fn open_quote(before: &str) -> Option<usize> {
    let mut best = None;
    for q in ['"', '\''] {
        if before.matches(q).count() % 2 == 1 {
            if let Some(i) = before.rfind(q) {
                let after_ws = before[..i]
                    .chars()
                    .next_back()
                    .map(|p| p.is_whitespace())
                    .unwrap_or(true);
                if after_ws {
                    best = Some(best.map_or(i, |b: usize| b.max(i)));
                }
            }
        }
    }
    best.map(|q| q + 1)
}

fn script_dir(command: &str, home: &str) -> Option<String> {
    let idx = command.find("start.py")?;
    let before = &command[..idx + "start.py".len()];
    let last_ws = before.rfind(char::is_whitespace);
    let start = match open_quote(before) {
        Some(s) => s,
        None => path_start(before, last_ws),
    };
    let path = expand_script(&before[start..], home);
    if path.contains('$') {
        return None;
    }
    let dir = paths::dirname(&path);
    if dir.is_empty() {
        None
    } else {
        Some(dir)
    }
}

fn candidate_dirs(dest: &str, settings: &str) -> Vec<String> {
    let mut out = vec![dest.to_string()];
    let home = paths::home_dir();
    let Ok(Value::Object(s)) =
        serde_json::from_str::<Value>(&std::fs::read_to_string(settings).unwrap_or_default())
    else {
        return out;
    };
    let Some(Value::Object(hooks)) = s.get("hooks") else {
        return out;
    };
    for entries in hooks.values() {
        let Value::Array(entries) = entries else {
            continue;
        };
        for e in entries {
            let Some(Value::Array(hs)) = e.get("hooks") else {
                continue;
            };
            for h in hs {
                if let Some(cmd) = h.get("command").and_then(|c| c.as_str()) {
                    if let Some(d) = script_dir(cmd, &home) {
                        if !out.contains(&d) {
                            out.push(d);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Only our own server: the token in .control proves it. A Python server started from another folder is
/// recognized by its hook path and stopped too. Returns False if the port is taken by something else.
fn stop_tracker(dest: &str, port: &str) -> bool {
    let settings = settings_path();
    let dirs = candidate_dirs(dest, &settings);
    let r = start::stop_dirs(&dirs, port);
    if r != "unknown" {
        return true;
    }
    println!(
        "Port {} is used by another program; it was left running. Set TOKENOMETRO_PORT (or --port) to use another port.",
        port
    );
    false
}

fn copy_files() -> Result<(), String> {
    let dest = start::data_dir();
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_name = start::exe_name();
    let src = exe_path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    if realpath(&src) != realpath(&dest) {
        let dst_exe = join(&dest, &exe_name);
        std::fs::copy(&exe_path, &dst_exe).map_err(|e| e.to_string())?;
        for f in [
            "clients.example.json",
            "README.md",
            "README.es.md",
            "LICENSE",
        ] {
            let s = join(&src, f);
            if paths::is_file(&s) {
                let d = join(&dest, f);
                std::fs::copy(&s, &d).map_err(|e| e.to_string())?;
            }
        }
        start::update_prices(&src, &dest)?;
    }
    if realpath(&src) != realpath(&dest) {
        start::mark(&dest, "git");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = join(&dest, &exe_name);
        if let Ok(md) = std::fs::metadata(&p) {
            let mut perm = md.permissions();
            perm.set_mode(0o755);
            let _ = std::fs::set_permissions(&p, perm);
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let dest = start::data_dir();
    let settings = settings_path();
    let port = start::port_from(args);
    let with_status = args.iter().any(|a| a == "--statusline");
    if args.iter().any(|a| a == "--uninstall") {
        if let Err(e) = edit_settings("remove", true, &port) {
            eprintln!("Could not install: {}", e);
            return 1;
        }
        stop_tracker(&dest, &port);
        println!(
            "Hook removed and Tokenometro stopped. To delete everything, delete the folder \"{}\"",
            dest
        );
        return 0;
    }
    let mut notes: Vec<String> = Vec::new();
    let port_free = stop_tracker(&dest, &port);
    let edited: Result<Option<String>, String> =
        copy_files().and_then(|_| edit_settings("add", with_status, &port));
    let msg = match edited {
        Ok(m) => m,
        Err(e) => {
            eprintln!(
                "Could not install: {}\n(Is {} valid JSON?) The files are in {}.",
                e, settings, dest
            );
            return 1;
        }
    };
    if msg.as_deref() == Some("statusline-taken") {
        let (_, status) = commands(&port);
        notes.push("- You already have a statusLine and it was left untouched. To let the dashboard see plan usage, chain it:".to_string());
        notes.push(format!("    {} --tee | <your current command>", status));
    }
    println!("Reading your Claude Code history (the first run can take a while)...");
    let exe = join(&dest, &start::exe_name());
    let _ = std::process::Command::new(&exe)
        .arg("ingest")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status();
    if std::env::var("TOKENOMETRO_NO_START").ok().as_deref() != Some("1") && port_free {
        if let Err(e) = start::launch(&dest, &port) {
            eprintln!("{}", e);
            return 1;
        }
    }
    println!(
        "\nDone. Dashboard: http://127.0.0.1:{}  (starts by itself when you open Claude Code).\n- Group by client: copy {} to clients.json and edit it  - your prices: {}\n- Backup of your previous settings.json: {}.bak-tokenometro-*\n- Uninstall: {}",
        port,
        join(&dest, "clients.example.json"),
        join(&dest, "prices.local.json"),
        settings,
        uninstall_command()
    );
    for n in notes {
        println!("{}", n);
    }
    let _ = App::new;
    0
}

#[cfg(test)]
mod tests {
    use super::script_dir;

    #[test]
    fn script_dir_accepts_a_windows_path_with_spaces_and_no_quotes() {
        let home = r"C:\Users\Ana Pérez";
        let cmd = r"python C:\Users\Ana Pérez\AppData\Local\tokenometro\start.py";
        assert_eq!(
            script_dir(cmd, home).as_deref(),
            Some(r"C:\Users\Ana Pérez\AppData\Local\tokenometro")
        );
        // the interpreter itself also lives in a folder with spaces and is quoted
        let cmd = r#""C:\Program Files\Python\python.exe" C:\Users\Ana Pérez\AppData\Local\tokenometro\start.py --port 7878"#;
        assert_eq!(
            script_dir(cmd, home).as_deref(),
            Some(r"C:\Users\Ana Pérez\AppData\Local\tokenometro")
        );
    }

    #[test]
    fn script_dir_reads_the_quoted_paths_of_settings_json() {
        let home = "/home/ana pérez";
        // hook written by install.py on Unix: $HOME inside double quotes
        let cmd = r#"python3 "$HOME/.local/share/tokenometro/start.py" --port 7878"#;
        assert_eq!(
            script_dir(cmd, home).as_deref(),
            Some("/home/ana pérez/.local/share/tokenometro")
        );
        // hook written by install.py on Windows: both paths quoted, slashes normalized
        let cmd = r#""C:/Program Files/Python/python.exe" "C:/Users/Ana Pérez/AppData/Local/tokenometro/start.py" --port 7878"#;
        assert_eq!(
            script_dir(cmd, r"C:\Users\Ana Pérez").as_deref(),
            Some("C:/Users/Ana Pérez/AppData/Local/tokenometro")
        );
    }
}
