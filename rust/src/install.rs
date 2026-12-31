//! Installer: copies the executable and docs to the data folder, updates prices.json, edits settings.json.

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
        Regex::new(
            r#"(?:^|[/\\"'\s])tokenometro(?:\.exe)?["']?\s+(?:start|statusline)["']?(?:\s|$)"#,
        )
        .unwrap()
    })
}

/// Any hook or statusLine that runs one of ours is ours: the Python hooks (start.sh, start.py,
/// statusline.py) and the Rust executable (`tokenometro start` / `tokenometro statusline`).
pub fn is_ours_command(command: &str) -> bool {
    py_ours_re().is_match(command) || rust_ours_re().is_match(command)
}

/// The whole command, with nothing chained to it: only such a hook is removed or replaced.
fn alone_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r#"^\s*(?:(?:& )?(?:"(?:[^"\r\n]*[/\\])?tokenometro(?:\.exe)?""#,
            r#"|'(?:(?:[^'\r\n]|'')*[/\\])?tokenometro(?:\.exe)?'"#,
            r#"|(?:[^"';&|\r\n]*[/\\])?tokenometro(?:\.exe)?)\s+(?:start|statusline)"#,
            r#"|[^;&|\r\n]*tokenometro[/\\](?:start\.(?:sh|py)|statusline\.py)["']?"#,
            r#"|powershell [^;&|\r\n]*& '(?:[^'\r\n]|'')*tokenometro(?:\.exe)?' statusline")"#,
            r#"(?:\s+--[a-z]+(?:[ =]\d+)?)*\s*$"#
        ))
        .unwrap()
    })
}

/// A hook or statusLine entry as one command line, also in the exec form (command + args).
fn command_line(h: &Value) -> Option<String> {
    let command = h.get("command")?.as_str()?;
    Some(match h.get("args").and_then(Value::as_array) {
        Some(args) => args
            .iter()
            .filter_map(Value::as_str)
            .fold(format!("\"{command}\""), |line, a| format!("{line} {a}")),
        None => command.to_string(),
    })
}

fn ours(h: &Value) -> bool {
    command_line(h).is_some_and(|c| is_ours_command(&c))
}

fn ours_alone(h: &Value) -> bool {
    command_line(h).is_some_and(|c| alone_re().is_match(&c))
}

fn settings_path() -> String {
    paths::settings_file(&paths::home_dir())
}

/// `<executable> statusline`, valid in Git Bash and in PowerShell (which Claude Code uses on Windows
/// without Git): a quoted path is only a string to PowerShell.
fn windows_statusline(exe: &str) -> String {
    let exe = exe.replace('\\', "/");
    if exe
        .chars()
        .all(|c| c.is_alphanumeric() || "/:._-~".contains(c))
    {
        format!("{exe} statusline")
    } else {
        format!(
            "powershell -NoProfile -Command \"& '{}' statusline\"",
            exe.replace('\'', "''")
        )
    }
}

/// The SessionStart hook. On Windows in exec form, which needs no shell at all.
fn hook_entry(port: &str) -> Value {
    let mut args = vec![val_s("start")];
    if port != "7878" {
        args.extend([val_s("--port"), val_s(port)]);
    }
    if cfg!(windows) {
        let exe = join(&start::data_dir(), &start::exe_name()).replace('\\', "/");
        obj! {
            "type" => val_s("command"),
            "command" => val_s(&exe),
            "args" => Value::Array(args),
            "timeout" => val_i(5),
        }
    } else {
        let (hook, _) = commands(port);
        obj! {"type" => val_s("command"), "command" => val_s(&hook), "timeout" => val_i(5)}
    }
}

pub fn commands(port: &str) -> (String, String) {
    let exe = start::exe_name();
    let (mut hook, status) = if cfg!(windows) {
        let path = join(&start::data_dir(), &exe);
        (format!("{} start", q(&path)), windows_statusline(&path))
    } else {
        let base = unix_exe();
        (format!("{} start", base), format!("{} statusline", base))
    };
    if port != "7878" {
        hook.push_str(&format!(" --port {}", port));
    }
    (hook, status)
}

/// The quoted program for a Unix shell: under $HOME unless another folder was chosen.
fn unix_exe() -> String {
    let (dir, exe) = (start::data_dir(), start::exe_name());
    if dir == paths::data_dir() {
        format!("\"$HOME/.local/share/tokenometro/{exe}\"")
    } else {
        q(&join(&dir, &exe))
    }
}

fn uninstall_command() -> String {
    let exe = start::exe_name();
    if cfg!(windows) {
        // the call operator is what PowerShell needs to run a quoted path
        format!("& {} uninstall", q(&join(&start::data_dir(), &exe)))
    } else {
        format!("{} uninstall", unix_exe())
    }
}

/// The --port of the installed hook (7878 when it has none). None without a hook of ours.
pub fn hook_port(settings: &str) -> Option<String> {
    let s = crate::settings::read_settings(settings).ok()?;
    let line = s
        .get("hooks")?
        .get("SessionStart")?
        .as_array()?
        .iter()
        .filter_map(|e| e.get("hooks")?.as_array())
        .flatten()
        .filter_map(command_line)
        .find(|c| is_ours_command(c))?;
    let mut words = line.split_whitespace().skip_while(|w| *w != "--port");
    Some(match words.nth(1) {
        Some(p) => p.to_string(),
        None => "7878".to_string(),
    })
}

/// The folder of a hook that runs the Python version from a clone named otherwise.
fn python_clone(h: &Value) -> Option<String> {
    let command = command_line(h)?;
    if command.contains([';', '&', '|']) {
        return None;
    }
    let dir = script_dir(&command, &paths::home_dir())?;
    let tracker = std::fs::read_to_string(join(&dir, "tracker.py")).ok()?;
    tracker
        .to_ascii_lowercase()
        .contains("tokenometro")
        .then_some(dir)
}

/// What the user made with the other copy comes along, without overwriting what there is here.
fn bring_data(dest: &str, settings: &str) -> Vec<String> {
    let mut notes = Vec::new();
    for dir in candidate_dirs(dest, settings).iter().skip(1) {
        if !paths::is_file(&join(dir, "tracker.py")) || realpath(dir) == realpath(dest) {
            continue;
        }
        // the log goes with its database, never onto another one
        let new_db = !paths::is_file(&join(dest, "usage.db"));
        for name in [
            "usage.db",
            "usage.db-wal",
            "clients.json",
            "prices.local.json",
        ] {
            let (from, to) = (join(dir, name), join(dest, name));
            let wanted = if name.starts_with("usage.db") {
                new_db
            } else {
                !paths::is_file(&to)
            };
            if wanted && paths::is_file(&from) {
                match start::copy_file(&from, &to) {
                    Ok(()) => notes.push(format!("- Copied {name} from {dir}")),
                    Err(e) => notes.push(format!("- Could not copy {from}: {e}")),
                }
            }
        }
    }
    notes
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
    let mut s = crate::settings::read_settings(&settings)?;
    let before = s.clone();
    let (_, status) = commands(port);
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
                    hs.retain(|h| !ours_alone(h) && python_clone(h).is_none());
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
                "hooks" => Value::Array(vec![hook_entry(port)]),
            });
        }
        if ss.is_empty() {
            hooks.shift_remove("SessionStart");
        } else {
            hooks.insert("SessionStart".to_string(), Value::Array(ss));
        }
        if hooks.is_empty() {
            s.shift_remove("hooks");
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
    // ours already there (the Python one, or another folder) is moved to this program either way
    if (with_status || cur.is_some()) && mode == "add" {
        if mine {
            s.insert(
                "statusLine".to_string(),
                obj! {"type" => val_s("command"), "command" => val_s(&status)},
            );
        } else if let Some(c) = &cur {
            if with_status && !ours(c) {
                msg = Some("statusline-taken".to_string());
            }
        }
    }
    if mode == "remove" {
        if let Some(c) = &cur {
            if ours_alone(c) {
                s.shift_remove("statusLine");
            } else if let Some(rest) = command_line(c).and_then(|line| {
                // chained as `<ours> --tee | <theirs>`: leave theirs, ours is about to be deleted
                let (first, rest) = line.split_once('|')?;
                (is_ours_command(first) && first.contains("--tee")).then(|| rest.trim().to_string())
            }) {
                if let Some(Value::Object(m)) = s.get_mut("statusLine") {
                    m.insert("command".to_string(), val_s(&rest));
                }
            }
        }
    }
    if s != before {
        if sp.exists() {
            let now = timeutil::now_local().format("%Y%m%d%H%M%S").to_string();
            let backup = crate::settings::unique_backup(&settings, &now);
            std::fs::copy(sp, &backup).map_err(|e| e.to_string())?;
            crate::settings::prune_backups(&settings, "bak-tokenometro-", 2);
        }
        crate::settings::write_settings(&settings, &s)?;
    }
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
    let Ok(s) = crate::settings::read_settings(settings) else {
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
/// recognized by its hook path and stopped too. Returns "stopped", "none" or "unknown" (the port is
/// taken by something else).
fn stop_tracker(dest: &str, port: &str) -> String {
    let settings = settings_path();
    let dirs = candidate_dirs(dest, &settings);
    start::stop_dirs(&dirs, port)
}

fn port_taken(port: &str) -> String {
    if start::listening(port) && !start::answers(port) {
        return format!("Port {port} did not answer in time; it was left running. Run install again in a minute.");
    }
    let free = (7879..7979)
        .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .map(|p| format!(" Port {p} is free: run install --port {p}"))
        .unwrap_or_default();
    format!("Port {port} is used by another program; it was left running.{free}")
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
        start::copy_file(&exe_path.to_string_lossy(), &dst_exe)?;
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
        start::update_prices(&dest)?;
    }
    if realpath(&src) != realpath(&dest) {
        start::mark(&dest, "git");
    }
    // the hook runs without the variable that chose this folder
    if dest != paths::data_dir() {
        std::fs::write(join(&dest, paths::HOME_MARKER), "").map_err(|e| e.to_string())?;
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

struct StartLock(Option<String>);

impl Drop for StartLock {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            start::release_lock(dir);
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let dest = start::data_dir();
    let settings = settings_path();
    let port = start::remembered_port(args);
    let with_status = args.iter().any(|a| a == "--statusline");
    if args.iter().any(|a| a == "--uninstall") {
        return uninstall(&dest, &settings, &port);
    }
    // everything that can fail on the user's side is checked before the server is stopped
    if let Err(e) = crate::settings::read_settings(&settings) {
        eprintln!("Could not install: {e}\n(Is {settings} valid JSON?) Nothing was changed.");
        return 1;
    }
    let mut notes: Vec<String> = Vec::new();
    // a session opening meanwhile must not relaunch the old version under our feet
    let _ = std::fs::create_dir_all(&dest);
    let _lock = StartLock(start::take_lock(&dest).then(|| dest.clone()));
    // the running server may be on another port than the one asked for now
    let running = start::control_port(&dest).filter(|old| *old != port);
    if let Some(old) = &running {
        stop_tracker(&dest, old);
    }
    if stop_tracker(&dest, &port) == "unknown" {
        eprintln!("{}", port_taken(&port));
        return 1;
    }
    let restart = |dest: &str| {
        let exe = join(dest, &start::exe_name());
        if paths::is_file(&exe) {
            let _ = start::launch(dest, running.as_deref().unwrap_or(&port));
        }
    };
    if let Err(e) = copy_files() {
        eprintln!("Could not copy the program to {dest}: {e}\nClose any other running tokenometro and try again.");
        restart(&dest);
        return 1;
    }
    notes.extend(bring_data(&dest, &settings));
    if let Err(e) = paths::save_options(&dest) {
        notes.push(format!("- Could not save the TOKENOMETRO_* options: {e}"));
    }
    let msg = match edit_settings("add", with_status, &port) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Could not edit {settings}: {e}\nThe program files are in {dest}.");
            restart(&dest);
            return 1;
        }
    };
    if msg.as_deref() == Some("statusline-taken") {
        let (_, status) = commands(&port);
        notes.push("- You already have a statusLine and it was left untouched. To let the dashboard see plan usage, chain it:".to_string());
        notes.push(format!("    {} --tee | <your current command>", status));
    }
    let old_plugin = crate::settings::read_settings(&settings)
        .ok()
        .is_some_and(|s| {
            s.get("enabledPlugins")
                .and_then(|v| v.as_object())
                .is_some_and(|m| {
                    m.iter()
                        .any(|(k, on)| k.starts_with("tokenometro@") && on.as_bool() == Some(true))
                })
        });
    if old_plugin {
        notes.push("- The old Tokenometro plugin is still enabled: uninstall it with /plugin in Claude Code, or it brings the Python version back.".to_string());
    }
    println!("Reading your Claude Code history (the first run can take a while)...");
    let exe = join(&dest, &start::exe_name());
    let log = join(&dest, "tracker.log");
    let ingested = std::process::Command::new(&exe)
        .arg("ingest")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ingested {
        eprintln!("Installed, but reading the history failed. See the message above.");
        return 1;
    }
    if std::env::var("TOKENOMETRO_NO_START").ok().as_deref() != Some("1") {
        let up = start::launch(&dest, &port).is_ok() && {
            start::wait_listening(&port);
            start::listening(&port)
        };
        if !up {
            eprintln!("Installed, but the dashboard did not start. See {log}");
            return 1;
        }
    }
    println!(
        "\nDone. Dashboard: http://127.0.0.1:{}  (starts by itself when you open Claude Code).\n- Group by client: copy {} to clients.json and edit it  - your prices: {}\n- Backups of settings.json, when there was one to change: {}.bak-tokenometro-*\n- Uninstall: {}",
        port,
        join(&dest, "clients.example.json"),
        join(&dest, "prices.local.json"),
        settings,
        uninstall_command()
    );
    for n in notes {
        println!("{}", n);
    }
    0
}

fn uninstall(dest: &str, settings: &str, port: &str) -> i32 {
    // stopped first: it must go even if settings.json cannot be edited
    let server = stop_tracker(dest, port);
    let applied = applied_changes(dest);
    if let Err(e) = edit_settings("remove", true, port) {
        eprintln!("Could not uninstall: {e}\n(Is {settings} valid JSON?) Remove the Tokenometro hook by hand.");
        return 1;
    }
    crate::notices::forget(dest);
    println!("Hook removed from {settings}.");
    println!("The weekly digests and improvement files stay in ~/.claude/reports (or your Claude folder).");
    match server.as_str() {
        "stopped" => println!("Tokenometro stopped."),
        "none" => println!("Tokenometro was not running on port {port}."),
        _ => println!(
            "Port {port} is used by a program that could not be stopped; it was left running."
        ),
    }
    if !applied.is_empty() {
        println!(
            "These recommendations you applied are still in settings.json ({}). To undo them, install again and press Undo, or remove them by hand.",
            applied.join(", ")
        );
    }
    println!(
        "To delete everything, delete the folder \"{dest}\", the reports in ~/.claude/reports and the backups {settings}.bak-tokenometro-*"
    );
    i32::from(server == "unknown")
}

/// The settings keys that recommendations applied from the dashboard still hold.
fn applied_changes(dest: &str) -> Vec<String> {
    let db = join(dest, "usage.db");
    let Ok(con) =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return Vec::new();
    };
    let Ok(mut q) = con.prepare("SELECT id FROM applied") else {
        return Vec::new();
    };
    let Ok(rows) = q.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten()
        .filter_map(|id| crate::settings::apply_items(&id))
        .flatten()
        .map(|(key, _)| key.to_string())
        .collect()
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
