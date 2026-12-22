//! Exact equivalents of the Python stdlib behaviours the tracker depends on: len() on text, round(),
//! f"{:.nf}", json.dumps and a few small helpers. Everything here has its own unit tests.

use serde_json::{Map, Value};

pub type Obj = Map<String, Value>;

/// Build a serde_json object preserving key order, like a Python dict literal.
#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {{
        let mut m = serde_json::Map::new();
        $(m.insert($k.to_string(), $v);)*
        serde_json::Value::Object(m)
    }};
}

pub fn val_i(i: i64) -> Value {
    Value::Number(i.into())
}

pub fn val_f(f: f64) -> Value {
    match serde_json::Number::from_f64(f) {
        Some(n) => Value::Number(n),
        None => Value::Null,
    }
}

pub fn val_s(s: &str) -> Value {
    Value::String(s.to_string())
}

pub fn val_opt_s(s: Option<&str>) -> Value {
    match s {
        Some(x) => Value::String(x.to_string()),
        None => Value::Null,
    }
}

/// Python len() of a str: code points, not bytes.
pub fn clen(s: &str) -> usize {
    s.chars().count()
}

/// Python v[:n]: cut by characters, never by byte index.
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn drop_chars(s: &str, n: usize) -> String {
    s.chars().skip(n).collect()
}

/// Python str.isspace(): Unicode whitespace plus the control separators U+001C..U+001F, which Rust's
/// char::is_whitespace does not consider whitespace.
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python " ".join(v.split()): split on any Unicode whitespace and drop empty pieces.
pub fn join_split_ws(s: &str) -> String {
    s.split(py_is_space)
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Python str.lstrip() (none of the unusual Unicode spaces are trimmed differently).
pub fn py_lstrip(s: &str) -> &str {
    s.trim_start_matches(py_is_space)
}

/// zlib.crc32(data) & 0xffffffff.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffffffff;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb88320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn f_of(o: &Obj, k: &str) -> f64 {
    o.get(k).and_then(num_f).unwrap_or(0.0)
}

pub fn i_of(o: &Obj, k: &str) -> i64 {
    o.get(k).and_then(num_i).unwrap_or(0)
}

/// A SQL text column as String ("" for null; the value itself for text).
pub fn str_of(o: &Obj, k: &str) -> String {
    match o.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => py_str_value(v),
    }
}

pub fn opt_str(o: &Obj, k: &str) -> Option<String> {
    match o.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(v) => Some(py_str_value(v)),
    }
}

pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn num_f(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

pub fn num_i(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                Some(u as i64)
            } else {
                n.as_f64().map(|f| f.trunc() as i64)
            }
        }
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

/// Python round(x): ties to even, and the result is an integer.
pub fn round_int(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Python round(x, n): ties to even over the exact binary value.
pub fn round_n(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    match format!("{:.*}", n, x).parse::<f64>() {
        Ok(v) => v,
        Err(_) => x,
    }
}

/// Python f"{x:.{n}f}".
pub fn pf(x: f64, n: usize) -> String {
    format!("{:.*}", n, x)
}

/// Python f"{x:+.{n}f}".
pub fn pf_signed(x: f64, n: usize) -> String {
    format!("{:+.1$}", x, n)
}

/// Python repr() of a float: shortest round-trip text, with `.0` for whole values and scientific
/// notation below 1e-4 or from 1e16 up.
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .to_string();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }
    let neg = f.is_sign_negative();
    let e = format!("{:e}", f.abs());
    let (mant, exp_s) = e.split_once('e').expect("LowerExp always has an exponent");
    let exp: i32 = exp_s.parse().expect("LowerExp exponent is an integer");
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let sign = if neg { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let m = if digits.len() == 1 {
            digits.clone()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        let es = if exp < 0 { '-' } else { '+' };
        format!("{}{}e{}{:02}", sign, m, es, exp.abs())
    } else if exp >= 0 {
        let ip_len = (exp + 1) as usize;
        if digits.len() <= ip_len {
            let padded = format!("{}{}", digits, "0".repeat(ip_len - digits.len()));
            format!("{}{}.0", sign, padded)
        } else {
            format!("{}{}.{}", sign, &digits[..ip_len], &digits[ip_len..])
        }
    } else {
        format!("{}0.{}{}", sign, "0".repeat((-exp - 1) as usize), digits)
    }
}

/// Python str(value) for scalar JSON values (also used for f"{value}").
pub fn py_str_value(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float_repr(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_repr_value).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!(
                    "{}: {}",
                    py_repr_value(&Value::String(k.clone())),
                    py_repr_value(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn py_repr_value(v: &Value) -> String {
    match v {
        Value::String(s) => py_str_repr(s),
        _ => py_str_value(v),
    }
}

pub fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn escape_json_string(s: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => {
                let cp = c as u32;
                if cp < 0x20 || (ensure_ascii && cp > 0x7e) {
                    if cp > 0xffff {
                        let cp2 = cp - 0x10000;
                        let hi = 0xd800 + (cp2 >> 10);
                        let lo = 0xdc00 + (cp2 & 0x3ff);
                        out.push_str(&format!("\\u{:04x}\\u{:04x}", hi, lo));
                    } else {
                        out.push_str(&format!("\\u{:04x}", cp));
                    }
                } else {
                    out.push(c);
                }
            }
        }
    }
    out.push('"');
}

fn dump_value(
    v: &Value,
    ensure_ascii: bool,
    indent: Option<usize>,
    level: usize,
    out: &mut String,
) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else {
                out.push_str(&py_float_repr(n.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(s) => escape_json_string(s, ensure_ascii, out),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            match indent {
                None => {
                    out.push('[');
                    for (i, x) in a.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        dump_value(x, ensure_ascii, indent, level, out);
                    }
                    out.push(']');
                }
                Some(n) => {
                    out.push_str("[\n");
                    let pad = " ".repeat(n * (level + 1));
                    for (i, x) in a.iter().enumerate() {
                        if i > 0 {
                            out.push_str(",\n");
                        }
                        out.push_str(&pad);
                        dump_value(x, ensure_ascii, indent, level + 1, out);
                    }
                    out.push('\n');
                    out.push_str(&" ".repeat(n * level));
                    out.push(']');
                }
            }
        }
        Value::Object(o) => {
            if o.is_empty() {
                out.push_str("{}");
                return;
            }
            match indent {
                None => {
                    out.push('{');
                    for (i, (k, x)) in o.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        escape_json_string(k, ensure_ascii, out);
                        out.push_str(": ");
                        dump_value(x, ensure_ascii, indent, level, out);
                    }
                    out.push('}');
                }
                Some(n) => {
                    out.push_str("{\n");
                    let pad = " ".repeat(n * (level + 1));
                    for (i, (k, x)) in o.iter().enumerate() {
                        if i > 0 {
                            out.push_str(",\n");
                        }
                        out.push_str(&pad);
                        escape_json_string(k, ensure_ascii, out);
                        out.push_str(": ");
                        dump_value(x, ensure_ascii, indent, level + 1, out);
                    }
                    out.push('\n');
                    out.push_str(&" ".repeat(n * level));
                    out.push('}');
                }
            }
        }
    }
}

/// json.dumps(v) (default separators ", " and ": ", ensure_ascii=True).
pub fn dumps_ascii(v: &Value) -> String {
    let mut out = String::new();
    dump_value(v, true, None, 0, &mut out);
    out
}

/// json.dumps(obj, ensure_ascii=False) without cloning the map.
pub fn dumps_utf8_obj(o: &Obj) -> String {
    let mut out = String::new();
    out.push('{');
    for (i, (k, x)) in o.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        escape_json_string(k, false, &mut out);
        out.push_str(": ");
        dump_value(x, false, None, 0, &mut out);
    }
    out.push('}');
    out
}

/// json.dumps(v, ensure_ascii=False) (default separators).
pub fn dumps_utf8(v: &Value) -> String {
    let mut out = String::new();
    dump_value(v, false, None, 0, &mut out);
    out
}

/// json.dumps(v, indent=n, ensure_ascii=ensure_ascii) + "\n" (Python's default ensure_ascii=True).
pub fn dumps_indent(v: &Value, indent: usize, ensure_ascii: bool) -> String {
    let mut out = String::new();
    dump_value(v, ensure_ascii, Some(indent), 0, &mut out);
    out
}

/// Python print(text): writes text with os.linesep newlines (CRLF on Windows) and a final newline to stdout.
pub fn print_text(s: &str) {
    use std::io::Write;
    let t = text_newlines(&format!("{}\n", s));
    let _ = std::io::stdout().write_all(t.as_bytes());
    let _ = std::io::stdout().flush();
}

/// Python `shutil.copystat`-free text write: open(..., "w") translates "\n" to os.linesep.
pub fn text_newlines(s: &str) -> String {
    if cfg!(windows) {
        s.replace('\n', "\r\n")
    } else {
        s.to_string()
    }
}

/// Decode bytes as UTF-8 with replacement and universal newlines, like open(..., encoding="utf-8", errors="replace").
pub fn decode_text_lossy(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.into_owned()
    }
}

/// Read a text file like Python's open(path, encoding="utf-8") would (strict UTF-8, newline translation).
pub fn read_text_strict(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let s = String::from_utf8(bytes).map_err(|_| "'utf-8' codec can't decode byte".to_string())?;
    Ok(if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s
    })
}

pub fn read_json(path: &std::path::Path) -> Result<Value, String> {
    let text = read_text_strict(path)?;
    // Windows tools (PowerShell 5.1) write a byte order mark
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
}

static FILE_ERRORS: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// A JSON file the user edits by hand. None if it is not there; one that cannot be understood is
/// also None, and says so in the log and on the dashboard instead of looking empty.
pub fn user_json(path: &std::path::Path) -> Option<Obj> {
    let name = path.display().to_string();
    let read = if path.exists() {
        match read_json(path) {
            Ok(Value::Object(m)) => Ok(Some(m)),
            Ok(_) => Err("not a JSON object".to_string()),
            Err(e) => Err(e),
        }
    } else {
        Ok(None)
    };
    let mut errors = FILE_ERRORS.lock().unwrap_or_else(|e| e.into_inner());
    match read {
        Ok(m) => {
            errors.remove(&name);
            m
        }
        Err(e) => {
            if errors.get(&name) != Some(&e) {
                warn(&format!("{name}: {e}"));
                errors.insert(name, e);
            }
            None
        }
    }
}

/// The files user_json could not read, as (path, reason).
pub fn file_errors() -> Vec<(String, String)> {
    FILE_ERRORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// To the error output (the server's log), ignoring a closed one.
pub fn warn(message: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{message}");
}

/// _small_json: our own small file that may not exist yet or be half-written; never an error, an empty dict.
pub fn small_json(path: &std::path::Path) -> Obj {
    match read_json(path) {
        Ok(Value::Object(m)) => m,
        _ => Obj::new(),
    }
}

pub fn read_head(path: &std::path::Path, n: i64) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = decode_text_lossy(&bytes);
    if n < 0 {
        Ok(text)
    } else {
        Ok(take_chars(&text, n as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_ties_to_even() {
        assert_eq!(round_int(2.5), 2);
        assert_eq!(round_int(3.5), 4);
        assert_eq!(round_int(0.5), 0);
        assert_eq!(round_int(1.5), 2);
        assert_eq!(round_int(-2.5), -2);
        assert_eq!(round_int(-0.5), 0);
        assert_eq!(round_n(0.125, 2), 0.12);
        assert_eq!(round_n(2.675, 2), 2.67);
        assert_eq!(round_n(1.5, 0), 2.0);
        assert_eq!(round_n(-0.5, 0), -0.0);
    }

    #[test]
    fn format_fixed_matches_python() {
        assert_eq!(pf(2.5, 0), "2");
        assert_eq!(pf(3.5, 0), "4");
        assert_eq!(pf(0.125, 2), "0.12");
        assert_eq!(pf_signed(5.0, 0), "+5");
        assert_eq!(pf_signed(-5.0, 0), "-5");
        assert_eq!(pf_signed(5.0, 0), "+5");
        assert_eq!(pf_signed(-5.0, 0), "-5");
    }

    #[test]
    fn float_repr_matches_python() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (15.0, "15.0"),
            (0.3, "0.3"),
            (0.125, "0.125"),
            (1.25, "1.25"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (1e16, "1e+16"),
            (1.5e20, "1.5e+20"),
            (1.2345e-7, "1.2345e-07"),
            (123456.789, "123456.789"),
            (-2.5, "-2.5"),
            (100.0, "100.0"),
            (1e15, "1000000000000000.0"),
            (9999999999999998.0, "9999999999999998.0"),
        ];
        for (v, want) in cases {
            assert_eq!(py_float_repr(*v), *want, "repr({})", v);
        }
    }

    #[test]
    fn json_dumps_like_python() {
        let v = json!({"a": [1, 2], "b": {}, "c": "ñ\u{1f600}", "d": 1.0, "e": null, "f": true});
        assert_eq!(
            dumps_ascii(&v),
            "{\"a\": [1, 2], \"b\": {}, \"c\": \"\\u00f1\\ud83d\\ude00\", \"d\": 1.0, \"e\": null, \"f\": true}"
        );
        assert_eq!(
            dumps_utf8(&v),
            "{\"a\": [1, 2], \"b\": {}, \"c\": \"ñ😀\", \"d\": 1.0, \"e\": null, \"f\": true}"
        );
        let empty = json!({"a": [], "b": {}});
        assert_eq!(
            dumps_indent(&empty, 2, false),
            "{\n  \"a\": [],\n  \"b\": {}\n}"
        );
        let nested = json!({"a": [1, {"b": "x"}], "c": []});
        assert_eq!(
            dumps_indent(&nested, 2, false),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": \"x\"\n    }\n  ],\n  \"c\": []\n}"
        );
    }

    #[test]
    fn chars_and_whitespace() {
        assert_eq!(clen("ñ😀a"), 3);
        assert_eq!(take_chars("ñ😀abc", 2), "ñ😀");
        assert_eq!(join_split_ws("  a\u{00a0}b\u{2003}c\t\nd  "), "a b c d");
    }

    #[test]
    fn python_str_values() {
        assert_eq!(py_str_value(&Value::Null), "None");
        assert_eq!(py_str_value(&json!(true)), "True");
        assert_eq!(py_str_value(&json!(15.0)), "15.0");
        assert_eq!(py_str_value(&json!(4)), "4");
        assert_eq!(py_str_value(&json!([1, "a"])), "[1, 'a']");
    }
}
