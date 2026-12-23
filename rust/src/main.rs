use chrono::Duration;
use std::io::Write;
use std::sync::OnceLock;
use tokenometro::config::{App, Ctx, ALL, SOURCES};
use tokenometro::pyfmt::*;
use tokenometro::timeutil::{parse_date, today_local, weekday_mon0};

const USAGE: &str = "usage: tokenometro <command> [options]

  serve                               ingest periodically and serve the dashboard
  ingest                              read new logs and print a short summary
  report [YYYY-MM] [--by client] [--client NAME] [--agent NAME] [--cur EUR] [--json]
                                      monthly CSV (or JSON) to stdout
                                      --agent: claude, codex, opencode, pi, kilo or commandcode
  digest [YYYY-MM-DD] [--json]        weekly Markdown (or JSON) summary to stdout
  statusline [--tee]                  Claude Code statusLine
  start [--port N] [--restart] [--plugin]   SessionStart hook: start the dashboard in the background
  install [--statusline] [--port N]   install or update, register the hook and start the dashboard
  uninstall                           remove the hook and our statusLine (keeps your data)
  open                                open the dashboard in the browser
  restart                             restart the dashboard
  demo [--port N] [--lang en|es] [--currency USD|EUR] [--no-open]   try the dashboard with made-up data
";

fn fullmatch(pat: &str, s: &str) -> bool {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<String, regex::Regex>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    let re = map
        .entry(pat.to_string())
        .or_insert_with(|| regex::Regex::new(&format!(r"\A(?:{})\z", pat)).expect("regex"));
    re.is_match(s)
}

fn opt<'a>(args: &'a [String], k: &str, default: &'a str) -> &'a str {
    if let Some(i) = args.iter().position(|x| x == k) {
        if i + 1 < args.len() {
            return &args[i + 1];
        }
    }
    default
}

// a typo must not silently give another period or an empty report
fn report_args(cmd: &str, rest: Vec<String>) -> Result<Option<Vec<String>>, String> {
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(None);
    }
    let date = if cmd == "report" {
        "[0-9]{4}-(0[1-9]|1[0-2])"
    } else {
        "[0-9]{4}-[0-9]{2}-[0-9]{2}"
    };
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => {}
            "--cur" | "--agent" | "--by" | "--client" if cmd == "report" => {
                let value = words.next().map(String::as_str).unwrap_or_default();
                let ok = match word.as_str() {
                    "--by" => matches!(value, "session" | "client"),
                    "--cur" => matches!(value.to_uppercase().as_str(), "USD" | "EUR"),
                    "--client" => {
                        value == ALL
                            || value == tokenometro::config::OTHERS
                            || App::new().client_names().iter().any(|c| c == value)
                    }
                    _ => !value.is_empty(),
                };
                if !ok {
                    return Err(format!("{word} does not take \"{value}\""));
                }
            }
            w if fullmatch(date, w) => {}
            _ => return Err(format!("unknown argument for {cmd}: {word}")),
        }
    }
    Ok(Some(rest))
}

/// Checked before anything runs: None asks for the usage. The commands that change something refuse
/// what they do not know (the hooks' `start` and `statusline` stay lenient).
fn cli_args(cmd: &str, rest: Vec<String>) -> Result<Option<Vec<String>>, String> {
    if cmd == "report" || cmd == "digest" {
        return report_args(cmd, rest);
    }
    let allowed: &[&str] = match cmd {
        "install" => &["--statusline"],
        "uninstall" | "restart" | "open" => &[],
        _ => return Ok(Some(rest)),
    };
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut words = rest.into_iter();
    while let Some(word) = words.next() {
        let port = match word.split_once('=') {
            Some(("--port", value)) => Some(value.to_string()),
            _ if word == "--port" => Some(words.next().unwrap_or_default()),
            _ => None,
        };
        match port {
            Some(p) if tokenometro::start::valid_port(&p) => {
                out.extend(["--port".to_string(), p]);
            }
            Some(p) => {
                return Err(format!(
                    "--port needs a number from 1 to 65535, not \"{p}\""
                ))
            }
            None if allowed.contains(&word.as_str()) => out.push(word),
            None => return Err(format!("unknown argument for {cmd}: {word}")),
        }
    }
    Ok(Some(out))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.is_empty() && owns_console() {
        // Double-click: no console to read the usage from, so install and open the dashboard.
        // The window stays visible until the install worked, so a failure can be read.
        let code = tokenometro::install::run(&[]);
        if code == 0 {
            hide_own_console();
            let port = tokenometro::start::remembered_port(&[]);
            match tokenometro::start::dashboard_url(&port, &App::new().paths.control) {
                Ok(url) => open_browser(&url),
                Err(e) => println!("{e}"),
            }
        } else {
            println!("\nPress Enter to close this window.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        std::process::exit(code);
    }
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    let rest: Vec<String> = if args.len() > 1 {
        args[1..].to_vec()
    } else {
        Vec::new()
    };
    let rest = match cli_args(cmd, rest) {
        Ok(Some(rest)) => rest,
        Ok(None) => {
            println!("{}", USAGE);
            return;
        }
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    match cmd {
        "version" | "--version" | "-V" => {
            println!("tokenometro {}", env!("CARGO_PKG_VERSION"));
        }
        "help" | "-h" | "--help" => {
            println!("{}", USAGE);
        }
        "ingest" => {
            let app = App::new();
            let t0 = std::time::Instant::now();
            let n = match tokenometro::ingest::ingest(&app) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            let elapsed = t0.elapsed().as_secs_f64();
            let ctx = Ctx::new();
            let r = match tokenometro::data::data(&app, &ctx, 7, ALL, &app.cut_default()) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            let k = r
                .get("kpi_range")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let tokens = f_of(&k, "tokens");
            let cost = f_of(&k, "cost");
            let cache_pct = f_of(&k, "cache_pct");
            let prompts = py_str_value(k.get("prompts").unwrap_or(&serde_json::Value::Null));
            print_text(&ctx.trf(
                &app,
                format!(
                    "{} new records in {:.1}s · 7 days: {} tokens, {} eq., cache {}%, {} messages",
                    n,
                    elapsed,
                    tokenometro::data::fmt_tok(&ctx, &app, tokens),
                    ctx.money(&app, cost, 2),
                    pf(cache_pct, 0),
                    prompts
                ),
                format!(
                    "{} registros nuevos en {:.1}s · 7 días: {} tokens, {} eq., caché {}%, {} mensajes",
                    n,
                    elapsed,
                    tokenometro::data::fmt_tok(&ctx, &app, tokens),
                    ctx.money(&app, cost, 2),
                    pf(cache_pct, 0),
                    prompts
                ),
            ));
            if let Some(ins) = r.get("insights").and_then(|v| v.as_array()) {
                for i in ins {
                    let pct = i.get("pct").filter(|v| !v.is_null()).and_then(num_f);
                    let prefix = match pct {
                        Some(p) => format!("[{}%] ", pf(p, 0)),
                        None => String::new(),
                    };
                    print_text(&format!(
                        " - {}",
                        prefix + &py_str_value(i.get("text").unwrap_or(&serde_json::Value::Null))
                    ));
                }
            }
            if let Some(unp) = r.get("unpriced").and_then(|v| v.as_array()) {
                for m in unp {
                    let model = py_str_value(m.get("model").unwrap_or(&serde_json::Value::Null));
                    print_text(&format!(
                        " ! {}",
                        ctx.trf(
                            &app,
                            format!(
                                "{} is not in prices.json: valued at the _default price.",
                                model
                            ),
                            format!(
                                "{} no está en prices.json: se valora al precio de _default.",
                                model
                            )
                        )
                    ));
                }
            }
        }
        "report" => {
            let app = App::new();
            let mut ctx = Ctx::new();
            let month = rest
                .iter()
                .find(|x| fullmatch("[0-9]{4}-[0-9]{2}", x))
                .cloned()
                .unwrap_or_else(|| {
                    tokenometro::timeutil::now_local()
                        .format("%Y-%m")
                        .to_string()
                });
            ctx.set_lang(&app.lang_default, &app);
            ctx.set_currency(&opt(&rest, "--cur", "").to_uppercase(), &app);
            let src = opt(&rest, "--agent", ALL);
            if src != ALL && !SOURCES.contains(&src) {
                let names = SOURCES.join(", ");
                eprintln!(
                    "{}",
                    ctx.trf(
                        &app,
                        format!("--agent must be one of: {names}"),
                        format!("--agent tiene que ser uno de: {names}")
                    )
                );
                std::process::exit(1);
            }
            if let Err(e) = tokenometro::ingest::ingest(&app) {
                eprintln!("{}", e);
                std::process::exit(1);
            }
            match tokenometro::reports::report_by(
                &app,
                &ctx,
                &month,
                opt(&rest, "--by", "session"),
                opt(&rest, "--client", ALL),
                rest.iter().any(|x| x == "--json"),
                src,
            ) {
                Ok(text) => {
                    // a closed pipe (| head) is a normal end; anything else lost the report
                    let out = std::io::stdout();
                    let written = out
                        .lock()
                        .write_all(text.as_bytes())
                        .and_then(|_| out.lock().flush());
                    if let Err(e) = written {
                        if e.kind() != std::io::ErrorKind::BrokenPipe {
                            eprintln!("Could not write the output: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            }
        }
        "digest" => {
            let app = App::new();
            let mut ctx = Ctx::new();
            ctx.set_lang(&app.lang_default, &app);
            if let Err(e) = tokenometro::ingest::ingest(&app) {
                eprintln!("{}", e);
                std::process::exit(1);
            }
            let day_arg = rest
                .iter()
                .find(|x| fullmatch("[0-9]{4}-[0-9]{2}-[0-9]{2}", x))
                .cloned();
            let d = match day_arg {
                Some(day) => match parse_date(&day) {
                    Some(d) => d,
                    None => {
                        eprintln!("Invalid isoformat string: '{}'", day);
                        std::process::exit(1);
                    }
                },
                None => today_local() - Duration::days(7),
            };
            let monday = d - Duration::days(weekday_mon0(d));
            match tokenometro::reports::digest(
                &app,
                &ctx,
                monday,
                rest.iter().any(|x| x == "--json"),
            ) {
                Ok(text) => {
                    // a closed pipe (| head) is a normal end; anything else lost the report
                    let out = std::io::stdout();
                    let written = out
                        .lock()
                        .write_all(text.as_bytes())
                        .and_then(|_| out.lock().flush());
                    if let Err(e) = written {
                        if e.kind() != std::io::ErrorKind::BrokenPipe {
                            eprintln!("Could not write the output: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            }
        }
        "serve" => {
            let app = std::sync::Arc::new(App::new());
            if let Err(e) = tokenometro::server::run_server(app) {
                eprintln!("{}", e);
                std::process::exit(1);
            }
        }
        "statusline" => {
            tokenometro::statusline::main(&rest);
        }
        "start" => {
            let code = tokenometro::start::run_cli(&rest, None);
            std::process::exit(code);
        }
        "install" => {
            std::process::exit(tokenometro::install::run(&rest));
        }
        "uninstall" => {
            let mut a = vec!["--uninstall".to_string()];
            a.extend(rest.iter().cloned());
            std::process::exit(tokenometro::install::run(&a));
        }
        "restart" => {
            let mut a = vec!["--restart".to_string()];
            a.extend(rest.iter().cloned());
            let code = tokenometro::start::run_cli(&a, Some(tokenometro::start::data_dir()));
            std::process::exit(code);
        }
        "demo" => {
            if let Err(e) = tokenometro::demo::run(&rest, open_browser) {
                eprintln!("{}", e);
                std::process::exit(1);
            }
        }
        tokenometro::demo::CHILD => {
            if let Err(e) = tokenometro::demo::serve() {
                eprintln!("{}", e);
                std::process::exit(1);
            }
        }
        "open" => {
            let port = tokenometro::start::remembered_port(&rest);
            let url = format!("http://127.0.0.1:{}", port);
            if !tokenometro::start::listening(&port) {
                println!("Tokenometro is not running on {}. Start it with: tokenometro restart (or open Claude Code)", url);
                std::process::exit(1);
            }
            match tokenometro::start::dashboard_url(&port, &App::new().paths.control) {
                Ok(url) => {
                    open_browser(&url);
                    println!("{}", url);
                }
                Err(e) => {
                    println!("{e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!("{}", USAGE);
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    fn GetConsoleWindow() -> *mut core::ffi::c_void;
    fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd: i32) -> i32;
}

/// Only when this process is alone on its console (Explorer double click) and not in the user's terminal.
#[cfg(windows)]
fn owns_console() -> bool {
    let mut pids = [0u32; 4];
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 }
}

#[cfg(windows)]
fn hide_own_console() {
    let hwnd = unsafe { GetConsoleWindow() };
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, 0);
        }
    }
}

fn open_browser(url: &str) {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let _ = Command::new(format!(r"{system}\System32\cmd.exe"))
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}
