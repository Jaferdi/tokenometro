//! SessionStart hook (`start`): starts Tokenometro in the background unless it is already listening.
use crate::obj;

use crate::paths::{self, join, tenv};
use crate::pyfmt::*;
use crate::timeutil;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

pub fn here_dir() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_string_lossy().into_owned()))
        .unwrap_or_else(|| ".".to_string())
}

pub fn exe_name() -> String {
    format!("{}{}", env!("CARGO_PKG_NAME"), std::env::consts::EXE_SUFFIX)
}

/// Where an installed Tokenometro lives: the plugin cache changes on every update, this doesn't.
pub fn data_dir() -> String {
    let fallback = paths::marked_home().unwrap_or_else(paths::data_dir);
    paths::env_or("TOKENOMETRO_HOME", &fallback)
}

/// The port Tokenometro last listened on, from the .control it left in d.
pub fn control_port(d: &str) -> Option<String> {
    let c = read_json(std::path::Path::new(&join(d, ".control"))).ok()?;
    c.get("port").map(py_str_value).filter(|p| valid_port(p))
}

pub fn valid_port(port: &str) -> bool {
    port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// port_from for the commands typed by hand (install, uninstall, restart, open): without --port or
/// TOKENOMETRO_PORT they mean the port that is in use, or the one the installed hook asks for.
pub fn remembered_port(args: &[String]) -> String {
    if args.iter().any(|a| a == "--port") || !tenv("PORT", "").is_empty() {
        return port_from(args);
    }
    let data = data_dir();
    let listening_on = control_port(&data).filter(|p| listening(p));
    let hooked = || {
        let settings = paths::settings_file(&paths::home_dir());
        crate::install::hook_port(&settings)
    };
    listening_on
        .or_else(hooked)
        .or_else(|| control_port(&data))
        .unwrap_or_else(|| "7878".to_string())
}

pub fn port_from(args: &[String]) -> String {
    if let Some(i) = args.iter().position(|x| x == "--port") {
        if i + 1 < args.len() {
            return args[i + 1].clone();
        }
    }
    tenv("PORT", "7878")
}

pub fn listening(port: &str) -> bool {
    let Ok(p) = port.trim().parse::<u16>() else {
        return false;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], p));
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

fn http_get(port: &str, path: &str) -> Option<Vec<u8>> {
    http_get_with(port, path, None)
}

pub fn host_name() -> String {
    #[cfg(unix)]
    {
        extern "C" {
            fn gethostname(name: *mut core::ffi::c_char, len: usize) -> i32;
        }
        let mut buf = [0u8; 256];
        // SAFETY: the buffer outlives the call and its real length is passed
        if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
        String::new()
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}

/// The other computer whose server is using this data folder now: its .control was written or touched
/// in the last minutes (a server that died with its computer stops counting).
pub fn used_elsewhere(d: &str) -> Option<String> {
    let path = join(d, ".control");
    let age = std::fs::metadata(&path)
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .unwrap_or_default();
    let c = read_json(std::path::Path::new(&path)).ok()?;
    let host = c.get("host")?.as_str()?;
    (!host.is_empty() && host != host_name() && age < Duration::from_secs(300))
        .then(|| host.to_string())
}

pub fn answers(port: &str) -> bool {
    http_get(port, "/health").is_some()
}

fn control_token(control: &str) -> Option<String> {
    let c = read_json(std::path::Path::new(control)).ok()?;
    Some(c.as_object()?.get("token")?.as_str()?.to_string())
}

/// Ask for a login code. None: nothing answered. 403: the server does not know our token.
fn login_code(port: &str, control: &str) -> Option<(u16, String)> {
    // the port opens before .control is written: only an answer means that the key is there
    http_get(port, "/health")?;
    let token = control_token(control).unwrap_or_default();
    let resp = http_get_with(port, "/api/login-code", Some(&token))?;
    let text = String::from_utf8_lossy(&resp);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    Some((status, body.trim().to_string()))
}

/// The address to hand to the browser: it carries a one-time code that leaves the key as a cookie.
pub fn dashboard_url(port: &str, control: &str) -> Result<String, String> {
    let base = format!("http://127.0.0.1:{port}");
    match login_code(port, control) {
        Some((200, code)) => Ok(format!("{base}/login?code={code}")),
        Some((403, _)) => Err(format!(
            "The Tokenometro on {base} belongs to another account or data folder. Use another port: tokenometro install --port {}",
            port.parse::<u16>().unwrap_or(7878).saturating_add(1)
        )),
        // an older version still running has no key to give
        _ => Ok(base),
    }
}

fn http_get_with(port: &str, path: &str, token: Option<&str>) -> Option<Vec<u8>> {
    let p = port.trim().parse::<u16>().ok()?;
    let addr = SocketAddr::from(([127, 0, 0, 1], p));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let auth = token
        .map(|t| format!("X-Tokenometro-Token: {t}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}Connection: close\r\n\r\n",
        path, p, auth
    );
    s.write_all(req.as_bytes()).ok()?;
    // whatever holds the port may never stop talking
    let mut resp = Vec::new();
    let since = std::time::Instant::now();
    let mut chunk = [0u8; 8192];
    loop {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        resp.extend_from_slice(&chunk[..n]);
        if resp.len() > 8 << 20 || since.elapsed() > Duration::from_secs(10) {
            return None;
        }
    }
    Some(resp)
}

/// The Python version answers with BaseHTTPRequestHandler's `Server: ... Python/x.y` header, "ok" at
/// /health and its page at /. None of them computes anything.
pub fn is_python_tokenometro(port: &str) -> bool {
    let Some(health) = http_get(port, "/health") else {
        return false;
    };
    let text = String::from_utf8_lossy(&health);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let python = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("server:") && l.contains("python/")
    });
    python
        && body.trim() == "ok"
        && http_get(port, "/").is_some_and(|page| {
            String::from_utf8_lossy(&page)
                .to_ascii_lowercase()
                .contains("tokenometro")
        })
}

fn quit_request(port: &str, token: &str) -> bool {
    let Ok(p) = port.trim().parse::<u16>() else {
        return false;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], p));
    let mut s = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "GET /api/quit HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Tokenometro-Token: {}\r\nConnection: close\r\n\r\n",
        p, token
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut resp = Vec::new();
    if s.read_to_end(&mut resp).is_err() {
        return false;
    }
    let head = String::from_utf8_lossy(&resp);
    let first = head.lines().next().unwrap_or("");
    first.starts_with("HTTP/1.") && first.contains(" 200 ")
}

/// Stop the Tokenometro listening on port, proving it is ours with the token it left in d/.control.
pub fn stop(d: &str, port: &str) -> String {
    if !listening(port) {
        return "none".to_string();
    }
    // like in login_code: before the first answer, .control may be missing or hold an old key
    if !answers(port) {
        return "unknown".to_string();
    }
    let c = match read_json(std::path::Path::new(&join(d, ".control"))) {
        Ok(Value::Object(m)) => m,
        _ => return "unknown".to_string(),
    };
    let port_val = c.get("port").map(py_str_value).unwrap_or_default();
    if port_val != port {
        return "unknown".to_string();
    }
    let token = match c.get("token").and_then(|v| v.as_str()) {
        Some(t) => t.to_string(),
        None => return "unknown".to_string(),
    };
    if !quit_request(port, &token) {
        return "unknown".to_string();
    }
    for _ in 0..50 {
        if !listening(port) {
            return "stopped".to_string();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    "unknown".to_string()
}

/// Like stop(), but a Python server started from another folder keeps its .control next to its start.py.
/// Only when the HTTP response identifies our Python server are the other folders tried.
pub fn stop_dirs(dirs: &[String], port: &str) -> String {
    if !listening(port) {
        return "none".to_string();
    }
    // asked here first, or a program that never answers would be waited for at every step below
    if !answers(port) {
        return "unknown".to_string();
    }
    let mut iter = dirs.iter();
    if let Some(first) = iter.next() {
        let r = stop(first, port);
        if r != "unknown" {
            return r;
        }
    }
    if !is_python_tokenometro(port) {
        return "unknown".to_string();
    }
    for d in iter {
        let r = stop(d, port);
        if r != "unknown" {
            return r;
        }
    }
    "unknown".to_string()
}

fn same_file(a: &str, b: &str) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

pub fn copy_file(s: &str, d: &str) -> Result<(), String> {
    swap_in(d, |tmp| std::fs::copy(s, tmp).map(|_| ()))
}

/// Write aside and swap, so a server starting at that moment never reads half a file.
fn swap_in(d: &str, write: impl FnOnce(&str) -> std::io::Result<()>) -> Result<(), String> {
    let tmp = format!("{}.tmp{}", d, std::process::id());
    let swapped = write(&tmp).and_then(|_| replace(&tmp, d));
    if swapped.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    swapped.map_err(|e| e.to_string())
}

/// A server that has just been stopped closes its port before its process ends, and until then Windows
/// refuses to replace its executable: insist for a few seconds.
fn replace(tmp: &str, d: &str) -> std::io::Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::rename(tmp, d) {
            Err(_) if cfg!(windows) && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(100))
            }
            r => return r,
        }
    }
}

pub const LOCAL_NOTE: &str = "Your own prices: they win over prices.json, which is replaced on every update. Give only what differs, \
e.g. {\"claude-opus-5-5\": {\"input\": 4.5}} or {\"_currency\": {\"eur_per_usd\": 0.95}}. Restart Tokenometro after editing.";

/// Embedded, so the executable on its own is enough to install, update or run the demo.
pub const PRICES: &str = include_str!("../../prices.json");

/// prices.json belongs to the repo and is replaced on every update; the user's own prices live in
/// prices.local.json, which always wins. Returns True if prices.json was replaced.
pub fn update_prices(dest: &str) -> Result<bool, String> {
    let d = join(dest, "prices.json");
    let local = join(dest, "prices.local.json");
    let local_exists = std::path::Path::new(&local).exists();
    if !local_exists && std::fs::read(&d).is_ok_and(|now| now != PRICES.as_bytes()) {
        let stamp = timeutil::now_local().format("%Y%m%d%H%M%S");
        let copy = format!("{d}.bak-{stamp}");
        std::fs::copy(&d, &copy).map_err(|e| e.to_string())?;
        warn(&format!(
            "prices.json is replaced; the previous one is in {copy}. Move your own prices to {local}."
        ));
    }
    if !local_exists {
        let obj = obj! {"_note" => val_s(LOCAL_NOTE)};
        let text = format!("{}\n", dumps_indent(&obj, 1, false));
        let tmp = format!("{}.tmp{}", local, std::process::id());
        std::fs::write(&tmp, text_newlines(&text).as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &local).map_err(|e| e.to_string())?;
    }
    if std::fs::read(&d).is_ok_and(|now| now == PRICES.as_bytes()) {
        return Ok(false);
    }
    swap_in(&d, |tmp| std::fs::write(tmp, PRICES))?;
    Ok(true)
}

fn code_files() -> Vec<String> {
    let exe = exe_name();
    let mut files = vec![exe];
    for f in [
        "clients.example.json",
        "README.md",
        "README.es.md",
        "LICENSE",
    ] {
        files.push(f.to_string());
    }
    files
}

/// Plugin mode: keep the code and the shipped prices in dest up to date. The running server is stopped before
/// its executable is replaced (Windows refuses to replace a running one). Returns (changed, stopped): changed
/// if the executable or prices.json changed (the server reads the currency block only when it starts),
/// stopped if the server was stopped here.
pub fn sync(src: &str, dest: &str, port: &str) -> Result<(bool, bool), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let exe = exe_name();
    let mut changed = false;
    let mut stopped = false;
    for f in code_files() {
        let s = join(src, &f);
        let d = join(dest, &f);
        if paths::is_file(&s) && !(paths::is_file(&d) && same_file(&s, &d)) {
            if f == exe {
                stopped = stop(dest, port) == "stopped";
                changed = true;
            }
            copy_file(&s, &d)?;
        }
    }
    if update_prices(dest)? {
        changed = true;
        if !stopped {
            stopped = stop(dest, port) == "stopped";
        }
    }
    Ok((changed, stopped))
}

/// Remember how this copy was installed, so the update notice shows the right command.
pub fn mark(d: &str, via: &str) {
    let p = join(d, "install.json");
    if let Ok(Value::Object(m)) = read_json(std::path::Path::new(&p)) {
        if m.get("via").and_then(|v| v.as_str()) == Some(via) {
            return;
        }
    }
    let text = dumps_ascii(&obj! {"via" => val_s(via)});
    let _ = std::fs::write(&p, text.as_bytes());
}

/// Two sessions opening at once: only the one that creates the lock starts it. A lock older than a minute
/// is stale (whoever held it died). It is moved aside with a rename, which only one racer can win, and put
/// back if what was moved turns out to be a fresh lock taken by someone else in the meantime.
pub fn take_lock(d: &str) -> bool {
    let lock = join(d, ".starting");
    let is_fresh = |p: &str| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .map(|t| {
                SystemTime::now()
                    .duration_since(t)
                    .map(|d| d.as_secs_f64() <= 60.0)
                    .unwrap_or(true)
            })
            .unwrap_or(false)
    };
    for _ in 0..2 {
        match std::fs::create_dir(&lock) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if is_fresh(&lock) {
                    return false;
                }
                let aside = format!("{}.stale{}", lock, std::process::id());
                if std::fs::rename(&lock, &aside).is_err() {
                    return false;
                }
                if is_fresh(&aside) {
                    let _ = std::fs::rename(&aside, &lock);
                    return false;
                }
                let _ = std::fs::remove_dir(&aside);
            }
            Err(_) => return false,
        }
    }
    false
}

pub fn release_lock(d: &str) {
    let _ = std::fs::remove_dir(join(d, ".starting"));
}

pub fn launch(d: &str, port: &str) -> Result<(), String> {
    let log = join(d, "tracker.log");
    if let Ok(md) = std::fs::metadata(&log) {
        if md.len() > 1_048_576 {
            let _ = std::fs::rename(&log, format!("{}.1", log));
        }
    }
    let exe = join(d, &exe_name());
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let _ = std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o600));
    }
    let out = options.open(&log).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg("serve")
        .current_dir(d)
        .env("TOKENOMETRO_PORT", port)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Like Python's close_fds=True: do not let the detached server inherit the caller's std handles
        // (otherwise whoever ran the hook with captured pipes waits for the server to exit).
        extern "system" {
            fn GetStdHandle(n: u32) -> *mut core::ffi::c_void;
            fn SetHandleInformation(h: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
        }
        for id in [-10i32, -11, -12] {
            let h = unsafe { GetStdHandle(id as u32) };
            if !h.is_null() && h as isize != -1 {
                unsafe {
                    SetHandleInformation(h, 1, 0);
                }
            }
        }
        cmd.creation_flags(0x00000008 | 0x00000200 | 0x08000000); // DETACHED_PROCESS | NEW_PROCESS_GROUP | NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setsid() -> i32;
        }
        unsafe {
            cmd.pre_exec(|| {
                if setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn wait_listening(port: &str) {
    let since = std::time::Instant::now();
    while since.elapsed() < Duration::from_secs(3) {
        if listening(port) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn main_inner(args: &[String], here_override: Option<String>) -> Result<(), String> {
    let here = here_override.unwrap_or_else(here_dir);
    let port = port_from(args);
    let plugin = args.iter().any(|a| a == "--plugin");
    let d = if plugin { data_dir() } else { here.clone() };
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let mut stopped = false;
    let locked = take_lock(&d);
    let result: Result<(), String> = (|| {
        if plugin && locked {
            mark(&d, "plugin");
        }
        if plugin && locked {
            let was_up = listening(&port);
            stopped = match sync(&here, &d, &port) {
                Ok((_, stopped)) => stopped,
                Err(e) => {
                    // A failed update must not leave the user without the server that was running.
                    if was_up && !listening(&port) {
                        let _ = launch(&d, &port);
                        wait_listening(&port);
                    }
                    return Err(e);
                }
            };
        }
        if args.iter().any(|a| a == "--restart") {
            stopped = stop(&d, &port) == "stopped" || stopped;
        }
        if listening(&port) {
            let health = http_get(&port, "/health").unwrap_or_default();
            if !health.ends_with(b"ok") {
                return Err(format!(
                    "port {port} is used by another program; set TOKENOMETRO_PORT or install with --port"
                ));
            }
            // M-20: someone else's server would show their data, not ours
            if matches!(login_code(&port, &join(&d, ".control")), Some((403, _))) {
                return Err(format!(
                    "port {port} is used by the Tokenometro of another account or folder; set TOKENOMETRO_PORT or install with --port"
                ));
            }
        }
        if listening(&port) || !(locked || stopped) {
            return Ok(());
        }
        if let Some(host) = used_elsewhere(&d) {
            return Err(format!(
                "{d} is in use by Tokenometro on {host}: SQLite cannot be shared between computers. Set TOKENOMETRO_HOME to a local folder"
            ));
        }
        launch(&d, &port)?;
        wait_listening(&port);
        Ok(())
    })();
    if locked {
        release_lock(&d);
    }
    result
}

/// Run `start` like the SessionStart hook: never fail, never print; on error leave a trace in start-error.log.
pub fn run_cli(args: &[String], here_override: Option<String>) -> i32 {
    crate::paths::Paths::new().remember_projects_dirs();
    let here = here_override.clone().unwrap_or_else(here_dir);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        main_inner(args, here_override)
    }));
    let err = match outcome {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(_) => Some("panic in start".to_string()),
    };
    let by_hand = args.iter().any(|a| a == "--restart");
    let failed = err.is_some();
    if let Some(e) = err {
        if by_hand {
            eprintln!("{e}");
        }
        let p = join(&here, "start-error.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
        {
            let now = timeutil::now_local().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "{} {}", now, e);
        }
    }
    i32::from(by_hand && failed)
}
