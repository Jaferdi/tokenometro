//! HTTP server: the exact local-only contract of tracker.py (127.0.0.1, Host check, page/API tokens, Origin check).
use crate::obj;

use crate::config::{compare_digest, App, Ctx, ALL, OTHERS};
use crate::db;
use crate::paths::tenv;
use crate::pyfmt::*;
use crate::recs;
use crate::reports;
use crate::settings;
use crate::timeutil;
use serde_json::Value;
use std::io::Read;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Request, Response, ResponseBox, StatusCode};

const PAGE: &str = include_str!("../assets/page.html");

fn hdr(name: &'static str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn outcome(
    status: u16,
    ctype: Option<&str>,
    body: Vec<u8>,
    filename: Option<&str>,
    cache_control: bool,
    extra: Vec<(&'static str, String)>,
) -> Outcome {
    Outcome {
        status,
        ctype: ctype.map(|x| x.to_string()),
        body,
        filename: filename.map(|x| x.to_string()),
        cache_control,
        extra,
    }
}

struct Outcome {
    status: u16,
    ctype: Option<String>,
    body: Vec<u8>,
    filename: Option<String>,
    cache_control: bool,
    extra: Vec<(&'static str, String)>,
}

impl Outcome {
    fn ok(ctype: &str, body: Vec<u8>) -> Outcome {
        outcome(200, Some(ctype), body, None, true, Vec::new())
    }

    fn into_response(self) -> ResponseBox {
        let mut headers: Vec<Header> = Vec::new();
        if let Some(c) = &self.ctype {
            headers.push(hdr("Content-Type", c));
        }
        if let Some(f) = &self.filename {
            headers.push(hdr(
                "Content-Disposition",
                &format!("attachment; filename=\"{}\"", f),
            ));
        }
        if self.cache_control && !headers.iter().any(|h| h.field.equiv("Cache-Control")) {
            headers.push(hdr("Cache-Control", "no-store"));
        }
        for (k, v) in &self.extra {
            headers.push(hdr(k, v));
        }
        let len = self.body.len();
        if self.status == 204 && len == 0 && self.ctype.is_none() {
            let data: Box<dyn Read + Send> = Box::new(std::io::empty());
            return Response::new(StatusCode(self.status), headers, data, None, None);
        }
        let data: Box<dyn Read + Send> = Box::new(std::io::Cursor::new(self.body));
        Response::new(StatusCode(self.status), headers, data, Some(len), None)
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn error_outcome(code: u16, message: Option<&str>, explain: Option<&str>) -> Outcome {
    let (short, long): (&str, &str) = match code {
        400 => ("Bad Request", "Bad request syntax or unsupported method"),
        403 => (
            "Forbidden",
            "Request forbidden -- authorization will not help",
        ),
        404 => ("Not Found", "Nothing matches the given URI"),
        500 => ("Internal Server Error", "Server got itself in trouble"),
        501 => ("Not Implemented", "Server does not support this operation"),
        _ => ("???", "???"),
    };
    let msg = message.unwrap_or(short);
    let expl = explain.unwrap_or(long);
    let body = format!(
        "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: {}</p>\n        <p>Message: {}.</p>\n        <p>Error code explanation: {} - {}.</p>\n    </body>\n</html>\n",
        code,
        html_escape(msg),
        code,
        html_escape(expl)
    );
    outcome(
        code,
        Some("text/html;charset=utf-8"),
        body.into_bytes(),
        None,
        false,
        vec![("Connection", "close".to_string())],
    )
}

fn error_500_message(e: &str) -> Outcome {
    error_outcome(500, Some(&take_chars(e, 200)), None)
}

fn json_error(code: u16, msg: &str) -> Outcome {
    let body = dumps_ascii(&obj! {"ok" => Value::Bool(false), "error" => val_s(msg)});
    outcome(
        code,
        Some("application/json"),
        body.into_bytes(),
        None,
        false,
        Vec::new(),
    )
}

fn request_header(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_string())
}

fn split_url(url: &str) -> (&str, &str) {
    match url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (url, ""),
    }
}

fn local_ok(req: &Request) -> bool {
    // a web page that points its own domain at 127.0.0.1 (DNS rebinding) would send its domain as Host
    let host = request_header(req, "Host").unwrap_or_default();
    let h = if host.starts_with('[') {
        match host.split(']').next() {
            Some(x) => format!("{}]", x),
            None => String::new(),
        }
    } else {
        match host.rsplit_once(':') {
            Some((a, _)) => a.to_string(),
            None => host,
        }
    };
    h == "127.0.0.1" || h == "localhost" || h == "[::1]"
}

fn origin_local(origin: &str) -> bool {
    // urllib.parse.urlparse(origin).hostname in ("127.0.0.1", "localhost", "::1")
    let trimmed = origin.trim_matches(|c: char| c <= ' ' || c == '\u{7f}');
    let cleaned: String = trimmed
        .chars()
        .filter(|c| *c != '\t' && *c != '\r' && *c != '\n')
        .collect();
    let after_scheme = match cleaned.find(':') {
        Some(i)
            if i > 0 && {
                let scheme = &cleaned[..i];
                let mut cs = scheme.chars();
                cs.next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
            } =>
        {
            &cleaned[i + 1..]
        }
        _ => return false,
    };
    let rest = match after_scheme.strip_prefix("//") {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = match authority.rsplit_once('@') {
        Some((_, h)) => h,
        None => authority,
    };
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        match rest.split_once(']') {
            Some((h, _)) => h.to_string(),
            None => return false,
        }
    } else {
        match hostport.split_once(':') {
            Some((h, _)) => h.to_string(),
            None => hostport.to_string(),
        }
    };
    let host = host.to_ascii_lowercase();
    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

fn parse_qs(query: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((a, b)) => (a, b),
            None => (part, ""),
        };
        let k = url_decode_plus(k);
        let v = url_decode_plus(v);
        if v.is_empty() {
            continue; // parse_qs(keep_blank_values=False)
        }
        out.push((k, v));
    }
    out
}

fn url_decode_plus(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let h = (bytes[i + 1] as char).to_digit(16);
                let l = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn qs_get(qs: &[(String, String)], key: &str, default: &str) -> String {
    qs.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| default.to_string())
}

fn py_decimal(c: char) -> Option<u32> {
    let cp = c as u32;
    if cp < 0x80 {
        return if c.is_ascii_digit() {
            Some(cp - 0x30)
        } else {
            None
        };
    }
    const BLOCKS: &[(u32, u32)] = &[
        (0x0660, 10),
        (0x06F0, 10),
        (0x07C0, 10),
        (0x0966, 10),
        (0x09E6, 10),
        (0x0A66, 10),
        (0x0AE6, 10),
        (0x0B66, 10),
        (0x0BE6, 10),
        (0x0C66, 10),
        (0x0CE6, 10),
        (0x0D66, 10),
        (0x0DE6, 10),
        (0x0E50, 10),
        (0x0ED0, 10),
        (0x0F20, 10),
        (0x1040, 10),
        (0x1090, 10),
        (0x17E0, 10),
        (0x1810, 10),
        (0x1946, 10),
        (0x19D0, 10),
        (0x1A80, 10),
        (0x1A90, 10),
        (0x1B50, 10),
        (0x1BB0, 10),
        (0x1C40, 10),
        (0x1C50, 10),
        (0xA620, 10),
        (0xA8D0, 10),
        (0xA900, 10),
        (0xA9D0, 10),
        (0xAA50, 10),
        (0xABF0, 10),
        (0xFF10, 10),
        (0x104A0, 10),
        (0x10D30, 10),
        (0x11066, 10),
        (0x110F0, 10),
        (0x11136, 10),
        (0x111D0, 10),
        (0x112F0, 10),
        (0x11450, 10),
        (0x114D0, 10),
        (0x11650, 10),
        (0x116C0, 10),
        (0x11730, 10),
        (0x118E0, 10),
        (0x11950, 10),
        (0x11C50, 10),
        (0x11D50, 10),
        (0x11DA0, 10),
        (0x16A60, 10),
        (0x16B50, 10),
        (0x1D7CE, 50),
        (0x1E140, 10),
        (0x1E2F0, 10),
        (0x1E950, 10),
        (0x1FBF0, 10),
    ];
    for (start, len) in BLOCKS {
        if cp >= *start && cp < *start + *len {
            return Some((cp - *start) % 10);
        }
    }
    None
}

/// Python int(s) for base 10 (spaces, sign, Unicode digits, single underscores), then max(1, min(365, v)).
fn py_days(s: &str) -> Option<i64> {
    let t = s.trim_matches(crate::pyfmt::py_is_space);
    if t.is_empty() {
        return None;
    }
    let mut chars = t.chars().peekable();
    let mut sign = 1i128;
    match chars.peek().copied() {
        Some('+') => {
            chars.next();
        }
        Some('-') => {
            chars.next();
            sign = -1;
        }
        _ => {}
    }
    let mut value: i128 = 0;
    let mut any = false;
    let mut prev_digit = false;
    while let Some(c) = chars.next() {
        if c == '_' {
            if !prev_digit
                || !chars
                    .peek()
                    .map(|x| py_decimal(*x).is_some())
                    .unwrap_or(false)
            {
                return None;
            }
            prev_digit = false;
            continue;
        }
        let d = py_decimal(c)?;
        any = true;
        prev_digit = true;
        value = value.saturating_mul(10).saturating_add(d as i128);
    }
    if !any || !prev_digit {
        return None;
    }
    Some((sign * value).clamp(1, 365) as i64)
}

fn re_fullmatch(pat: &str, s: &str) -> bool {
    regex::Regex::new(&format!(r"\A(?:{})\z", pat))
        .map(|re| re.is_match(s))
        .unwrap_or(false)
}

fn handle_get(app: &Arc<App>, req: &Request) -> Outcome {
    if !local_ok(req) {
        return error_outcome(
            403,
            Some("Tokenometro only answers on 127.0.0.1 or localhost"),
            None,
        );
    }
    let url = req.url().to_string();
    let (path, query) = split_url(&url);
    if path == "/api/quit" {
        let header = request_header(req, "X-Tokenometro-Token").unwrap_or_default();
        let token = app.tokens.lock().unwrap().control.clone();
        let ok = match token {
            Some(t) if !t.is_empty() => compare_digest(header.as_bytes(), t.as_bytes()),
            _ => false,
        };
        if !ok {
            return error_outcome(403, None, None);
        }
        let mut o = Outcome::ok("text/plain; charset=utf-8", b"bye".to_vec());
        o.extra.push(("__stop__", String::new()));
        return o;
    }
    let result: Result<Outcome, Outcome> = {
        let f = || -> Result<Outcome, Outcome> {
            let fail = |e: String| error_500_message(&e);
            if path == "/" {
                let deflang = app.lang_default.clone();
                let token = app.tokens.lock().unwrap().page.clone();
                let html = PAGE
                    .replace("__DEFLANG__", &deflang)
                    .replace("__PAGETOKEN__", &token);
                return Ok(Outcome::ok("text/html; charset=utf-8", html.into_bytes()));
            }
            if path == "/api/data" {
                let qs = parse_qs(query);
                let days_s = qs_get(&qs, "days", "7");
                let days = py_days(&days_s).ok_or_else(|| {
                    fail(format!(
                        "invalid literal for int() with base 10: '{}'",
                        days_s
                    ))
                })?;
                let mut client = qs_get(&qs, "client", ALL);
                if !app.client_names().contains(&client) && client != OTHERS {
                    client = ALL.to_string();
                }
                let mut cut = qs_get(&qs, "cut", &app.cut_default);
                if !re_fullmatch(r"\d{4}-\d{2}-\d{2}", &cut) {
                    cut = app.cut_default.clone();
                }
                let mut ctx = Ctx::new();
                ctx.set_currency(&qs_get(&qs, "cur", "").to_uppercase(), app);
                ctx.set_lang(&qs_get(&qs, "lang", "").to_lowercase(), app);
                let data =
                    crate::data::data_by(app, &ctx, days, &client, &cut, &qs_get(&qs, "src", ALL))
                        .map_err(fail)?;
                let body = dumps_ascii(&Value::Object(data));
                return Ok(Outcome::ok("application/json", body.into_bytes()));
            }
            if path == "/api/year" {
                let qs = parse_qs(query);
                let mut client = qs_get(&qs, "client", ALL);
                if !app.client_names().contains(&client) && client != OTHERS {
                    client = ALL.to_string();
                }
                let mut ctx = Ctx::new();
                ctx.set_currency(&qs_get(&qs, "cur", "").to_uppercase(), app);
                let year = crate::data::year_by(
                    app,
                    &ctx,
                    &client,
                    crate::timeutil::today_local(),
                    &qs_get(&qs, "src", ALL),
                )
                .map_err(fail)?;
                let body = dumps_ascii(&Value::Object(year));
                return Ok(Outcome::ok("application/json", body.into_bytes()));
            }
            if path == "/api/year-card" {
                let mut ctx = Ctx::new();
                ctx.set_currency(&qs_get(&parse_qs(query), "cur", "").to_uppercase(), app);
                let card = crate::data::year_card(app, &ctx, crate::timeutil::today_local())
                    .map_err(fail)?;
                let body = dumps_ascii(&card);
                return Ok(Outcome::ok("application/json", body.into_bytes()));
            }
            if path == "/api/session" {
                let qs = parse_qs(query);
                let sid = qs_get(&qs, "id", "");
                if !re_fullmatch(r"[0-9a-f-]{36}|ses_[0-9A-Za-z]+", &sid) {
                    return Err(error_outcome(400, None, None));
                }
                let detail = crate::data::session_detail(app, &sid).map_err(fail)?;
                let body = dumps_ascii(&Value::Object(detail));
                return Ok(Outcome::ok("application/json", body.into_bytes()));
            }
            if path == "/api/report.csv" {
                let qs = parse_qs(query);
                let month = qs_get(
                    &qs,
                    "month",
                    &timeutil::now_local().format("%Y-%m").to_string(),
                );
                if !re_fullmatch(r"[0-9]{4}-[0-9]{2}", &month) {
                    return Err(error_outcome(400, None, None));
                }
                let by = if qs_get(&qs, "by", "") == "client" {
                    "client"
                } else {
                    "session"
                };
                let mut client = qs_get(&qs, "client", ALL);
                if !app.client_names().contains(&client) && client != OTHERS {
                    client = ALL.to_string();
                }
                let mut ctx = Ctx::new();
                ctx.set_currency(&qs_get(&qs, "cur", "").to_uppercase(), app);
                ctx.set_lang(&qs_get(&qs, "lang", "").to_lowercase(), app);
                let text = reports::report_by(
                    app,
                    &ctx,
                    &month,
                    by,
                    &client,
                    false,
                    &qs_get(&qs, "src", ALL),
                )
                .map_err(fail)?;
                let body = format!("\u{feff}{}", text).into_bytes();
                let fname = format!(
                    "tokenometro-{}-{}.csv",
                    month,
                    if by == "client" {
                        "clients"
                    } else {
                        "sessions"
                    }
                );
                return Ok(outcome(
                    200,
                    Some("text/csv; charset=utf-8"),
                    body,
                    Some(&fname),
                    true,
                    Vec::new(),
                ));
            }
            if path == "/api/clients" {
                let mut names: Vec<Value> = app.client_names().iter().map(|c| val_s(c)).collect();
                names.push(val_s(OTHERS));
                let body = dumps_ascii(&Value::Array(names));
                return Ok(Outcome::ok("application/json", body.into_bytes()));
            }
            if path == "/favicon.ico" {
                return Ok(outcome(204, None, Vec::new(), None, false, Vec::new()));
            }
            if path == "/health" {
                return Ok(Outcome::ok("text/plain", b"ok".to_vec()));
            }
            Err(error_outcome(404, None, None))
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            Ok(r) => r,
            Err(_) => Err(error_outcome(500, None, None)),
        }
    };
    result.unwrap_or_else(|o| o)
}

fn classify(msg: String) -> (u16, String) {
    let four_hundred = msg.starts_with("this recommendation can't be applied from the dashboard")
        || msg == "nothing to undo"
        || msg == "unknown recommendation"
        || msg == "auto_apply must be 1 or 0"
        || msg == "settings.json is not a JSON object"
        || msg.contains("os error")
        || msg.starts_with("expected ")
        || msg.starts_with("invalid type")
        || msg.starts_with("trailing characters")
        || msg.starts_with("EOF while parsing")
        || msg.starts_with("key must be a string")
        || msg.starts_with("control character")
        || msg.starts_with("number out of range")
        || msg.starts_with("missing field");
    (if four_hundred { 400 } else { 500 }, msg)
}

fn handle_post(app: &Arc<App>, req: &mut Request) -> Outcome {
    if !local_ok(req) {
        return error_outcome(
            403,
            Some("Tokenometro only answers on 127.0.0.1 or localhost"),
            None,
        );
    }
    let url = req.url().to_string();
    let (path, _query) = split_url(&url);
    let page = request_header(req, "X-Tokenometro-Page").unwrap_or_default();
    let page_token = app.tokens.lock().unwrap().page.clone();
    let ok = compare_digest(page.as_bytes(), page_token.as_bytes());
    let origin = request_header(req, "Origin");
    let origin_ok = match &origin {
        Some(o) if !o.is_empty() => origin_local(o),
        _ => true,
    };
    if !ok || !origin_ok {
        return error_outcome(403, None, None);
    }
    let routes = [
        "/api/apply",
        "/api/undo",
        "/api/dismiss",
        "/api/restore",
        "/api/auto-apply",
    ];
    if !routes.contains(&path) {
        return error_outcome(404, None, None);
    }
    let result: Result<(), (u16, String)> = (|| {
        let cl = request_header(req, "Content-Length").unwrap_or_default();
        let n_raw: i64 = if cl.is_empty() {
            0
        } else {
            cl.trim().parse().map_err(|_| {
                (
                    400u16,
                    format!("invalid literal for int() with base 10: '{}'", cl),
                )
            })?
        };
        let n = n_raw.clamp(0, 4096) as usize;
        let mut body = vec![0u8; n];
        let mut got = 0usize;
        {
            let reader = req.as_reader();
            while got < n {
                match reader.read(&mut body[got..]) {
                    Ok(0) => break,
                    Ok(k) => got += k,
                    Err(e) => return Err((400, e.to_string())),
                }
            }
        }
        body.truncate(got);
        let data: Vec<u8> = if body.is_empty() {
            b"{}".to_vec()
        } else {
            body
        };
        let parsed: Value = serde_json::from_slice(&data).map_err(|e| (400u16, e.to_string()))?;
        let rid_val = match &parsed {
            Value::Object(m) => m.get("id").cloned().unwrap_or(Value::Null),
            _ => return Err((400u16, "object has no attribute 'get'".to_string())),
        };
        let rid = py_str_value(&rid_val);
        match path {
            "/api/apply" => settings::apply_rec(app, &rid).map_err(classify),
            "/api/undo" => settings::undo_rec(app, &rid).map_err(classify),
            "/api/dismiss" => recs::dismiss_rec(app, &rid).map_err(classify),
            "/api/restore" => recs::restore_rec(app, &rid).map_err(classify),
            _ => recs::set_auto_apply(app, &rid)
                .map(|_| ())
                .map_err(classify),
        }
    })();
    match result {
        Ok(()) => Outcome::ok(
            "application/json",
            dumps_ascii(&obj! {"ok" => Value::Bool(true)}).into_bytes(),
        ),
        Err((code, msg)) => json_error(code, &msg),
    }
}

fn handle_request(app: &Arc<App>, mut req: Request) {
    let method = req.method().as_str().to_string();
    let out = match method.as_str() {
        "GET" => handle_get(app, &req),
        "POST" => handle_post(app, &mut req),
        _ => error_outcome(501, None, None),
    };
    let stop = out.extra.iter().any(|(k, _)| *k == "__stop__");
    let mut out = out;
    out.extra.retain(|(k, _)| *k != "__stop__");
    let resp = out.into_response();
    let _ = req.respond(resp);
    if stop {
        app.stop.store(true, Ordering::SeqCst);
    }
}

pub fn write_control(app: &App) -> Result<(), String> {
    let token = crate::config::token_hex16();
    app.tokens.lock().unwrap().control = Some(token.clone());
    let tmp = format!("{}.tmp", app.paths.control);
    let payload = obj! {
        "port" => val_i(app.port as i64),
        "pid" => val_i(std::process::id() as i64),
        "token" => val_s(&token),
    };
    let text = dumps_ascii(&payload);
    reports::write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, &app.paths.control).map_err(|e| e.to_string())
}

fn remove_control_if_mine(app: &App) {
    let ours = app.tokens.lock().unwrap().control.clone();
    let Some(ours) = ours else { return };
    if let Ok(Value::Object(m)) = read_json(std::path::Path::new(&app.paths.control)) {
        if m.get("token").and_then(|v| v.as_str()) == Some(ours.as_str()) {
            let _ = std::fs::remove_file(&app.paths.control);
        }
    }
}

/// Bind first (a second copy fails here and leaves .control alone), then write .control and serve.
pub fn run_server(app: Arc<App>) -> Result<(), String> {
    let server = tiny_http::Server::http(("127.0.0.1", app.port)).map_err(|e| e.to_string())?;
    write_control(&app)?;
    {
        let a = app.clone();
        let _ = std::thread::Builder::new()
            .name("background".into())
            .spawn(move || crate::background::loop_(a));
    }
    while !app.stop.load(Ordering::SeqCst) {
        match server.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(req)) => {
                let a = app.clone();
                let _ = std::thread::Builder::new()
                    .name("http".into())
                    .spawn(move || handle_request(&a, req));
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    remove_control_if_mine(&app);
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: fn(&str) -> bool, _: &str) {
    let _ = tenv("PORT", "7878");
    let _ = db::connect;
}
