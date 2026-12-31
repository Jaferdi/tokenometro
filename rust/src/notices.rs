//! Notices of the system, for what happens while nobody looks at the page: little plan is left, it ran out, there is plan
//! again, and the summary of the week. Off until they are turned on in the page.
use crate::change::Change;
use crate::config::{App, Ctx};
use crate::data::{agent_of_window, plan_info, span_for};
use crate::db::{self, s};
use crate::obj;
use crate::paths::join;
use crate::prices::{cost_expr_for, load_prices};
use crate::pyfmt::*;
use crate::recs::pref;
use crate::reports;
use crate::timeutil::{local, parse_iso_keep_offset, to_local};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Utc};
use rusqlite::Connection;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

/// From this % of a window on, little is left.
const LOW: f64 = 90.0;
/// With the name of the program: without it the notice would come from "Windows PowerShell". What it says comes from the
/// standard input, and it uses no cmdlet: those of another version of PowerShell could be the ones found.
const TOAST: &str = r"try{
[Console]::OutputEncoding=[Text.Encoding]::UTF8
$key='HKEY_CURRENT_USER\Software\Classes\AppUserModelId\Tokenometro'
[Microsoft.Win32.Registry]::SetValue($key,'DisplayName','Tokenometro')
if($env:TK_ICON){[Microsoft.Win32.Registry]::SetValue($key,'IconUri',$env:TK_ICON)}
$null=[Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]
$null=[Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom,ContentType=WindowsRuntime]
$xml=[Windows.Data.Xml.Dom.XmlDocument]::new()
$xml.LoadXml([Console]::In.ReadToEnd())
$to=[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Tokenometro')
$to.Show([Windows.UI.Notifications.ToastNotification]::new($xml))
if($to.Setting -and $to.Setting -ne 'Enabled'){throw [string]$to.Setting}
}catch{[Console]::Error.Write($_.Exception.Message);exit 1}";

/// Who shows a title and a text.
pub type Show<'a> = dyn FnMut(&App, &str, &str) -> Result<(), String> + 'a;
type Notice = (String, String);

/// The language they are in; None while they are off.
fn language(con: &Connection) -> Result<Option<String>, String> {
    Ok(Some(pref(con, "notices", "0")?).filter(|v| v != "0"))
}

pub fn on(con: &Connection) -> Result<bool, String> {
    Ok(language(con)?.is_some())
}

fn save(con: &Connection, key: &str, value: &str) -> Result<(), String> {
    db::exec(
        con,
        "INSERT OR REPLACE INTO prefs(key, value) VALUES(?,?)",
        &[s(key), s(value)],
    )?;
    Ok(())
}

/// The switch of the page: '1' shows one to try, and they stay off if the system cannot show it. Not in the demo, which
/// leaves nothing in the computer.
pub fn set(app: &App, v: &str, lang: &str, show: &mut Show) -> Result<(), String> {
    if v != "0" && v != "1" {
        return Err("notices must be 1 or 0".to_string());
    }
    let con = db::connect(app)?;
    let mut ctx = Ctx::new();
    ctx.set_lang(lang, app);
    if v == "1" && !on(&con)? && !crate::demo::is_demo() {
        // what has already happened is on the page they are being turned on from
        news(&con, app, &ctx, Utc::now())?;
        let title = ctx.tr(app, "Notifications are on", "Avisos activados");
        let body = ctx.tr(
            app,
            "This is how Tokenometro will tell you when little plan is left, when it runs out and when you can go on.",
            "Así te dirá Tokenómetro cuándo queda poco plan, cuándo se agota y cuándo puedes seguir.",
        );
        show(app, title, body).map_err(|e| match e.starts_with("Disabled") {
            true => ctx.tr(
                app,
                "Windows has the notifications turned off (Settings > System > Notifications)",
                "Windows tiene apagadas las notificaciones (Configuración > Sistema > Notificaciones)",
            )
            .to_string(),
            false => e,
        })?;
    }
    save(&con, "notices", if v == "1" { ctx.lang(app) } else { "0" })
}

/// Shows what has happened since the last look.
pub fn watch(app: &App, now: DateTime<Utc>, show: &mut Show) -> Result<(), String> {
    // the plan of the demo is made up
    if crate::demo::is_demo() {
        return Ok(());
    }
    let con = db::connect(app)?;
    let Some(lang) = language(&con)? else {
        return Ok(());
    };
    let mut ctx = Ctx::new();
    ctx.set_lang(&lang, app);
    let mut end = Ok(());
    for (title, body) in news(&con, app, &ctx, now)? {
        // it will not be told again, and PowerShell can take too long the first time
        let shown = show(app, &title, &body).or_else(|_| show(app, &title, &body));
        end = end.and(shown);
    }
    end
}

/// A window of a plan as the page shows it now.
struct Window {
    kind: String,
    pct: f64,
    out: bool,
    reset: DateTime<FixedOffset>,
    eta: Option<DateTime<FixedOffset>>,
}

/// What was already said of a window, and when.
struct Told {
    out: bool,
    kind: String,
    reset: DateTime<FixedOffset>,
    at: DateTime<FixedOffset>,
}

impl Told {
    fn read(v: &Value) -> Option<Told> {
        let time = |k: &str| parse_iso_keep_offset(v[k].as_str()?);
        Some(Told {
            out: v["out"].as_bool()?,
            kind: v["kind"].as_str()?.to_string(),
            reset: time("reset")?,
            at: time("at")?,
        })
    }

    fn json(&self) -> Value {
        obj! {
            "out" => Value::Bool(self.out),
            "kind" => val_s(&self.kind),
            "reset" => val_s(&self.reset.to_rfc3339()),
            "at" => val_s(&self.at.to_rfc3339()),
        }
    }

    /// Codex can move the reset a few seconds from one reply to the next.
    fn is(&self, w: &Window) -> bool {
        self.kind == w.kind && (self.reset - w.reset).num_minutes().abs() < 60
    }
}

fn windows(plan: &Obj) -> Vec<Window> {
    let read = |w: &Value| {
        let refused = w["limit_at"].is_string();
        // a source that stopped does not know how much is left now
        if plan.get("stale").is_some_and(py_truthy) && !refused {
            return None;
        }
        let pct = w["pct"].as_f64()?;
        Some(Window {
            kind: w["kind"].as_str()?.to_string(),
            pct: w["pct_now"].as_f64().unwrap_or(pct),
            out: refused || pct >= 100.0,
            reset: local(&w["reset"])?,
            eta: local(&w["eta"]),
        })
    };
    let list = plan.get("windows").and_then(Value::as_array);
    list.into_iter().flatten().filter_map(read).collect()
}

/// What has happened since the last look, each thing only once.
fn news(con: &Connection, app: &App, ctx: &Ctx, now: DateTime<Utc>) -> Result<Vec<Notice>, String> {
    let known = pref(con, "notices_told", "[]")?;
    let list: Vec<Value> = serde_json::from_str(&known).unwrap_or_default();
    let mut told: Vec<Told> = list.iter().filter_map(Told::read).collect();
    let cost = cost_expr_for(&load_prices(&app.paths), &db::models(con)?);
    // no notice tells the tokens
    let plan = plan_info(con, ctx, app, &cost, "0", &mut [], now)?;
    let codex = plan.get("codex").and_then(Value::as_object);
    let texts = Texts { app, ctx, now };
    let mut out = Vec::new();
    for (name, plan) in [("Claude", Some(&plan)), ("Codex", codex)] {
        let windows = plan.map(windows).unwrap_or_default();
        out.extend(of_plan(con, &texts, name, &windows, &mut told)?);
    }
    if let Some(monday) = reports::last_digest(con, app)? {
        let week = monday.to_string();
        if pref(con, "notices_week", "")? != week {
            out.push(texts.week(monday, reports::week_change(con, app, ctx, monday)?));
            save(con, "notices_week", &week)?;
        }
    }
    let told = dumps_ascii(&Value::Array(told.iter().map(Told::json).collect()));
    if told != known {
        save(con, "notices_told", &told)?;
    }
    Ok(out)
}

fn of_plan(
    con: &Connection,
    texts: &Texts,
    name: &str,
    windows: &[Window],
    told: &mut Vec<Told>,
) -> Result<Vec<Notice>, String> {
    let (src, now) = (name.to_lowercase(), texts.now);
    let mut new: Vec<&Window> = Vec::new();
    // with nothing left in one, that little is left in another is told when there is plan again
    let used_up = windows.iter().any(|w| w.out);
    let worth = |w: &&Window| w.out || !used_up && w.pct >= LOW;
    for w in windows.iter().filter(worth) {
        // after saying that it ran out, that little is left is no news
        if !told.iter().any(|t| t.is(w) && (t.out || !w.out)) {
            told.push(Told {
                out: w.out,
                kind: w.kind.clone(),
                reset: w.reset,
                at: now.fixed_offset(),
            });
            new.push(w);
        }
    }
    let low = new.iter().filter(|w| !w.out);
    let mut out: Vec<Notice> = low.map(|w| texts.low(name, w)).collect();
    // of several at once, the one that takes longer is the one to wait for
    let longest = new.iter().filter(|w| w.out).max_by_key(|w| w.reset);
    out.extend(longest.map(|w| texts.out(name, w)));

    let over = |t: &Told| {
        t.reset <= now && agent_of_window(&t.kind) == src && !windows.iter().any(|w| t.is(w))
    };
    let (ended, rest): (Vec<Told>, Vec<Told>) = told.drain(..).partition(over);
    *told = rest;
    let Some(back) = ended.iter().filter(|t| t.out).max_by_key(|t| t.reset) else {
        return Ok(out);
    };
    // the computer can have been off since then, and a larger plan or paying for the extra usage do not wait for it; a
    // reply that was on its way when it ran out is neither
    let old = now - back.reset.to_utc() > Duration::hours(12);
    let after = back.at + Duration::minutes(10);
    let went_on = db::q(
        con,
        "SELECT 1 FROM msgs WHERE src=? AND ts > ? LIMIT 1",
        &[
            s(&src),
            s(&after.to_utc().format("%Y-%m-%dT%H:%M:%S").to_string()),
        ],
    )?;
    if !old && went_on.is_empty() && !used_up {
        out.push(texts.back(name, back));
    }
    Ok(out)
}

struct Texts<'a> {
    app: &'a App,
    ctx: &'a Ctx,
    now: DateTime<Utc>,
}

impl Texts<'_> {
    fn window(&self, kind: &str) -> String {
        let hours = span_for(kind).num_hours();
        let (en, es) = match hours {
            168 => ("weekly window".to_string(), "ventana semanal".to_string()),
            48.. => (
                format!("{}-day window", hours / 24),
                format!("ventana de {} días", hours / 24),
            ),
            _ => (
                format!("{hours}-hour window"),
                format!("ventana de {hours} h"),
            ),
        };
        self.ctx.trf(self.app, en, es)
    }

    fn day(&self, d: NaiveDate) -> String {
        let months = [
            "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
        ];
        self.ctx.trf(
            self.app,
            d.format("%b %-d").to_string(),
            format!("{} {}", d.day(), months[d.month0() as usize]),
        )
    }

    fn when(&self, t: DateTime<FixedOffset>) -> String {
        let hour = t.format("%H:%M");
        if t.date_naive() == to_local(self.now.fixed_offset()).date_naive() {
            return self
                .ctx
                .trf(self.app, format!("at {hour}"), format!("a las {hour}"));
        }
        let day = self.day(t.date_naive());
        self.ctx.trf(
            self.app,
            format!("on {day} at {hour}"),
            format!("el {day} a las {hour}"),
        )
    }

    fn low(&self, name: &str, w: &Window) -> Notice {
        let (window, reset) = (self.window(&w.kind), self.when(w.reset));
        let left = pf((100.0 - w.pct).max(1.0), 0);
        let title = self.ctx.trf(
            self.app,
            format!("{name}: {left}% of the {window} left"),
            format!("{name}: queda un {left} % de la {window}"),
        );
        let mut body = self.ctx.trf(
            self.app,
            format!("It resets {reset}."),
            format!("Se reinicia {reset}."),
        );
        if let Some(eta) = w.eta.map(|t| self.when(t)) {
            body += &self.ctx.trf(
                self.app,
                format!(" At this pace it runs out {eta}."),
                format!(" A este ritmo se agota {eta}."),
            );
        }
        (title, body)
    }

    fn out(&self, name: &str, w: &Window) -> Notice {
        let (window, reset) = (self.window(&w.kind), self.when(w.reset));
        (
            self.ctx.trf(
                self.app,
                format!("{name} has run out of plan"),
                format!("{name} se ha quedado sin plan"),
            ),
            self.ctx.trf(
                self.app,
                format!("The {window} is used up. It resets {reset}."),
                format!("La {window} está agotada. Se reinicia {reset}."),
            ),
        )
    }

    fn back(&self, name: &str, t: &Told) -> Notice {
        let (window, reset) = (self.window(&t.kind), self.when(t.reset));
        (
            self.ctx.trf(
                self.app,
                format!("You can use {name} again"),
                format!("Ya puedes seguir con {name}"),
            ),
            self.ctx.trf(
                self.app,
                format!("The {window} reset {reset}."),
                format!("La {window} se reinició {reset}."),
            ),
        )
    }

    fn week(&self, monday: NaiveDate, change: Option<Change>) -> Notice {
        let (from, to) = (self.day(monday), self.day(monday + Duration::days(6)));
        let dates = self.ctx.trf(
            self.app,
            format!("From {from} to {to}"),
            format!("Del {from} al {to}"),
        );
        let Some(change) = change else {
            let title = self.ctx.tr(
                self.app,
                "Your weekly summary is ready",
                "Ya tienes el resumen de la semana",
            );
            return (title.to_string(), format!("{dates}."));
        };
        let Some(why) = change.reason(self.app, self.ctx) else {
            let title = self.ctx.tr(
                self.app,
                "Weekly summary: about the same spend",
                "Resumen de la semana: casi el mismo gasto",
            );
            return (title.to_string(), format!("{dates}."));
        };
        let pct = pf(100.0 * (change.now / change.was - 1.0).abs(), 0);
        let (more, mas) = match change.now > change.was {
            true => ("more", "más"),
            false => ("less", "menos"),
        };
        (
            self.ctx.trf(
                self.app,
                format!("Weekly summary: {pct}% {more} spend"),
                format!("Resumen de la semana: un {pct} % {mas} de gasto"),
            ),
            self.ctx.trf(
                self.app,
                format!("{dates}, mostly because {why}."),
                format!("{dates}, sobre todo porque {why}."),
            ),
        )
    }
}

/// Gives a notice to the system, which needs nothing from outside the computer.
pub fn show(app: &App, title: &str, body: &str) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        let script = "display notification (item 2 of argv) with title \"Tokenometro\" subtitle (item 1 of argv)";
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.args([
            "-e",
            "on run argv",
            "-e",
            script,
            "-e",
            "end run",
            title,
            body,
        ]);
        return run(cmd, "");
    }
    let icon = icon_file(&app.paths.base);
    if !Path::new(&icon).exists() {
        std::fs::write(&icon, include_bytes!("../assets/icon.png")).map_err(|e| e.to_string())?;
    }
    if let Some(powershell) = windows_tool("WindowsPowerShell/v1.0/powershell.exe") {
        let mut cmd = Command::new(powershell);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", TOAST])
            .env("TK_ICON", icon);
        return run(cmd, &toast(app.port, title, body));
    }
    let mut cmd = Command::new("notify-send");
    cmd.args(["--app-name=Tokenometro", "--icon", &icon, title, body]);
    run(cmd, "")
}

fn icon_file(base: &str) -> String {
    join(base, "icon.png")
}

/// When uninstalling: the name and the icon that Windows shows in the notices, if there ever was one.
pub fn forget(base: &str) {
    if !Path::new(&icon_file(base)).exists() {
        return;
    }
    if let Some(reg) = windows_tool("reg.exe") {
        let key = r"HKCU\Software\Classes\AppUserModelId\Tokenometro";
        let mut cmd = Command::new(reg);
        cmd.args(["delete", key, "/f"]);
        let _ = run(cmd, "");
    }
}

/// A program of Windows, also from WSL: the notices there are those of Windows.
fn windows_tool(name: &str) -> Option<PathBuf> {
    let root = if cfg!(windows) {
        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string())
    } else {
        let wsl = |k: &&str| std::env::var_os(k).is_some();
        ["WSL_DISTRO_NAME", "WSL_INTEROP"].iter().find(|k| wsl(k))?;
        "/mnt/c/Windows".to_string()
    };
    Some(Path::new(&root).join("System32").join(name)).filter(|p| p.is_file())
}

/// Only ASCII: PowerShell would read anything else with the code page of the console.
fn toast(port: u16, title: &str, body: &str) -> String {
    let text = |t: &str| -> String {
        let safe = |c: char| c == ' ' || c.is_ascii_alphanumeric();
        t.chars()
            .map(|c| match safe(c) {
                true => c.to_string(),
                false => format!("&#{};", c as u32),
            })
            .collect()
    };
    format!(
        "<toast launch=\"http://127.0.0.1:{port}/\" activationType=\"protocol\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        text(title),
        text(body)
    )
}

/// Runs a program of the system without a window, for ten seconds at most.
fn run(mut cmd: Command, input: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // NO_WINDOW
    }
    let name = cmd.get_program().to_string_lossy().into_owned();
    let failed = |e: std::io::Error| format!("{name}: {e}");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let since = Instant::now();
    while since.elapsed().as_secs() < 10 {
        let Some(status) = child.try_wait().map_err(failed)? else {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        };
        if status.success() {
            return Ok(());
        }
        let mut why = Vec::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_end(&mut why);
        }
        let why = String::from_utf8_lossy(&why).trim().to_string();
        return Err(if why.is_empty() {
            format!("{name}: {status}")
        } else {
            why
        });
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("{name}: no answer"))
}

#[cfg(test)]
mod tests {
    use super::toast;

    #[test]
    fn a_toast_is_plain_ascii_whatever_the_text_says() {
        let xml = toast(7878, "Mañana <b>", "5 % & \"más\"");
        assert!(xml.is_ascii());
        assert!(
            xml.contains("<text>Ma&#241;ana &#60;b&#62;</text>"),
            "{xml}"
        );
        assert!(xml.contains("<text>5 &#37; &#38; &#34;m&#225;s&#34;</text>"));
        assert!(xml.contains("launch=\"http://127.0.0.1:7878/\""));
    }
}
