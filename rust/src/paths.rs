//! BASE (the executable/data folder), CLAUDE_DIRS, CLAUDE_HOME and the TOKENOMETRO_* environment variables.

use std::path::{Path, PathBuf};

pub fn sep() -> char {
    if cfg!(windows) {
        '\\'
    } else {
        '/'
    }
}

pub fn join(a: &str, b: &str) -> String {
    Path::new(a).join(b).to_string_lossy().into_owned()
}

pub fn join3(a: &str, b: &str, c: &str) -> String {
    Path::new(a).join(b).join(c).to_string_lossy().into_owned()
}

pub fn is_dir(p: &str) -> bool {
    Path::new(p).is_dir()
}

pub fn is_file(p: &str) -> bool {
    Path::new(p).is_file()
}

pub fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

pub fn basename(p: &str) -> String {
    // Python os.path.basename: text after the last separator (both kinds on Windows)
    let trimmed = p.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(i) => trimmed[i + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

pub fn dirname(p: &str) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(0) => trimmed[..1].to_string(),
        Some(i) => trimmed[..i].to_string(),
        None => String::new(),
    }
}

pub fn expanduser(p: &str, home: &str) -> String {
    if p == "~" {
        return home.to_string();
    }
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return join(home, rest);
    }
    p.to_string()
}

pub fn home_dir() -> String {
    if cfg!(windows) {
        if let Ok(v) = std::env::var("USERPROFILE") {
            if !v.is_empty() {
                return v;
            }
        }
        let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
        let path = std::env::var("HOMEPATH").unwrap_or_default();
        if !drive.is_empty() || !path.is_empty() {
            return format!("{}{}", drive, path);
        }
    }
    match std::env::var("HOME") {
        Ok(v) if !v.is_empty() => v,
        _ => ".".to_string(),
    }
}

pub fn env_or(name: &str, default: &str) -> String {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => v,
        _ => default.to_string(),
    }
}

/// _env(name, default): reads TOKENOMETRO_<name>.
pub fn tenv(name: &str, default: &str) -> String {
    let full = format!("TOKENOMETRO_{}", name);
    let env = env_or(&full, "");
    if !env.is_empty() {
        return env;
    }
    let kept = KEPT_OPTIONS
        .contains(&name)
        .then(|| saved_options(&base_dir()).remove(&full))
        .flatten();
    kept.unwrap_or_else(|| default.to_string())
}

const KEPT_OPTIONS: [&str; 5] = ["UPDATE_CHECK", "PRICE_REFRESH", "COST_WARN", "LANG", "CUT"];

fn saved_options(dir: &str) -> std::collections::BTreeMap<String, String> {
    std::fs::read_to_string(join(dir, "options.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Keep in `dir` the options present in this environment: the hook that starts the server may not have them.
pub fn save_options(dir: &str) -> std::io::Result<()> {
    let mut all = saved_options(dir);
    let before = all.clone();
    for name in KEPT_OPTIONS {
        let full = format!("TOKENOMETRO_{name}");
        let value = env_or(&full, "");
        if !value.is_empty() {
            all.insert(full, value);
        }
    }
    if all == before {
        return Ok(());
    }
    std::fs::write(join(dir, "options.json"), serde_json::to_string(&all)?)
}

/// Left by install in a folder chosen with TOKENOMETRO_HOME: the program in it knows it lives there.
pub const HOME_MARKER: &str = ".home";

pub fn marked_home() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join(HOME_MARKER)
        .is_file()
        .then(|| dir.to_string_lossy().into_owned())
}

pub fn base_dir() -> String {
    if let Ok(v) = std::env::var("TOKENOMETRO_HOME") {
        if !v.is_empty() {
            return v;
        }
    }
    if let Some(dir) = marked_home() {
        return dir;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            // run from the download folder after installing: the same database and prices
            let installed = data_dir();
            let name = exe.file_name().unwrap_or_default();
            if Path::new(&installed).join(name).is_file() {
                return installed;
            }
            return p.to_string_lossy().into_owned();
        }
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_string())
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub home: String,
    pub base: String,
    pub claude_dirs: Vec<String>,
    pub claude_home: String,
    pub projects_dirs: Vec<String>,
    pub projects: String,
    pub codex_home: String,
    pub codex_dirs: Vec<String>,
    pub codex_indexes: Vec<String>,
    pub opencode_dirs: Vec<String>,
    pub opencode_agents: String,
    pub kilo_dirs: Vec<String>,
    pub kilo_agents: String,
    pub pi_dirs: Vec<String>,
    pub pi_agents: String,
    pub commandcode_dirs: Vec<String>,
    pub commandcode_agents: String,
    pub db: String,
    pub prices: String,
    pub prices_local: String,
    pub control: String,
    pub clients_file: String,
    pub update_file: String,
    pub litellm_file: String,
    pub plan_file: String,
    pub sub_meter_glob: String,
    pub reports: String,
    pub settings: String,
}

pub fn windows_dirs_from_wsl(home: &str, root: &str) -> Vec<String> {
    let _ = home;
    windows_homes_from_wsl(root, ".claude", "projects")
}

pub fn windows_homes_from_wsl(root: &str, name: &str, sub: &str) -> Vec<String> {
    if std::env::var("WSL_DISTRO_NAME")
        .map(|v| v.is_empty())
        .unwrap_or(true)
        && std::env::var("WSL_INTEROP")
            .map(|v| v.is_empty())
            .unwrap_or(true)
    {
        return Vec::new();
    }
    let mut found = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for distro in rd.flatten() {
            let users = distro.path().join("Users");
            if let Ok(ru) = std::fs::read_dir(&users) {
                for user in ru.flatten() {
                    let dir = user.path().join(name);
                    if dir.join(sub).is_dir() {
                        found.push(dir.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    if found.len() == 1 {
        found
    } else {
        Vec::new()
    }
}

pub fn codex_homes(home: &str) -> Vec<String> {
    let env = std::env::var("CODEX_HOME").unwrap_or_default();
    if !env.is_empty() {
        return vec![expanduser(&env, home)];
    }
    let mut dirs = vec![join(home, ".codex")];
    dirs.extend(windows_homes_from_wsl("/mnt", ".codex", "sessions"));
    dirs
}

/// Data folder of OpenCode or its fork Kilo Code, the same on every system: XDG_DATA_HOME or ~/.local/share, plus the
/// Windows one inside WSL.
fn opencode_dirs(home: &str, name: &str) -> Vec<String> {
    let env = std::env::var("XDG_DATA_HOME").unwrap_or_default();
    let data = if env.is_empty() {
        let mut d = vec![join3(home, ".local", "share")];
        d.extend(windows_homes_from_wsl("/mnt", ".local/share", name));
        d
    } else {
        vec![expanduser(&env, home)]
    };
    data.iter().map(|d| join(d, name)).collect()
}

/// Global rules of OpenCode or Kilo Code, in their config folder: XDG_CONFIG_HOME or ~/.config.
fn opencode_agents(home: &str, name: &str) -> String {
    let env = std::env::var("XDG_CONFIG_HOME").unwrap_or_default();
    let config = if env.is_empty() {
        join(home, ".config")
    } else {
        expanduser(&env, home)
    };
    join3(&config, name, "AGENTS.md")
}

/// Pi's own folder: PI_CODING_AGENT_DIR or ~/.pi/agent.
fn pi_home(home: &str) -> String {
    expanduser(&env_or("PI_CODING_AGENT_DIR", "~/.pi/agent"), home)
}

/// Pi's sessions: in its own folder, and where PI_CODING_AGENT_SESSION_DIR or its settings send the new ones; plus the
/// Windows ones inside WSL.
fn pi_dirs(home: &str) -> Vec<String> {
    let own = pi_home(home);
    let set = crate::pyfmt::small_json(&Path::new(&own).join("settings.json"));
    let set = set.get("sessionDir").and_then(|v| v.as_str()).unwrap_or("");
    let moved = expanduser(&env_or("PI_CODING_AGENT_SESSION_DIR", set), home);
    let mut dirs = vec![join(&own, "sessions")];
    // a relative one starts at the folder each session was opened in
    if Path::new(&moved).is_absolute() {
        dirs.push(moved);
    }
    if env_or("PI_CODING_AGENT_DIR", "").is_empty() {
        let windows = windows_homes_from_wsl("/mnt", ".pi/agent", "sessions");
        dirs.extend(windows.iter().map(|d| join(d, "sessions")));
    }
    dirs
}

/// Command Code's sessions, plus the Windows ones inside WSL.
fn commandcode_dirs(home: &str) -> Vec<String> {
    let mut dirs = vec![join(home, ".commandcode")];
    dirs.extend(windows_homes_from_wsl("/mnt", ".commandcode", "projects"));
    dirs.iter().map(|d| join(d, "projects")).collect()
}

fn candidate_claude_dirs(home: &str) -> Vec<String> {
    let env = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
    let explicit: Vec<String> = env
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| expanduser(p, home))
        .collect();
    if !explicit.is_empty() {
        return explicit;
    }
    let mut d = vec![join(home, ".config/claude"), join(home, ".claude")];
    d.extend(windows_dirs_from_wsl(home, "/mnt"));
    d
}

/// The folders in use now: those with transcripts, or the last default when none has any yet.
pub fn claude_dirs(home: &str) -> Vec<String> {
    let mut dirs = candidate_claude_dirs(home);
    let with_projects: Vec<String> = dirs
        .iter()
        .filter(|d| is_dir(&join(d, "projects")))
        .cloned()
        .collect();
    if !with_projects.is_empty() {
        return with_projects;
    }
    // an empty leftover folder does not hide the real one: keep the last default
    dirs.drain(..dirs.len().saturating_sub(1));
    dirs
}

/// The settings.json Claude Code reads, the one we edit: CLAUDE_CONFIG_DIR or ~/.claude.
/// ~/.config/claude is only read for transcripts.
pub fn settings_file(home: &str) -> String {
    let env = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
    let first = env.split(',').next().unwrap_or("").trim();
    let base = if first.is_empty() {
        join(home, ".claude")
    } else {
        expanduser(first, home)
    };
    join(&base, "settings.json")
}

impl Paths {
    pub fn new() -> Paths {
        let home = home_dir();
        let base = base_dir();
        let cd = claude_dirs(&home);
        let claude_home = cd
            .iter()
            .find(|d| is_file(&join(d, "settings.json")))
            .cloned()
            .or_else(|| {
                // inside WSL its own folder wins over the Windows one, even before its first session
                let own = join(&home, ".claude");
                (is_dir(&own) && !windows_dirs_from_wsl(&home, "/mnt").is_empty()).then_some(own)
            })
            .unwrap_or_else(|| cd[0].clone());
        let projects = join(&cd[0], "projects");
        let projects_dirs: Vec<String> = candidate_claude_dirs(&home)
            .iter()
            .map(|d| join(d, "projects"))
            .collect();
        let codex = codex_homes(&home);
        let j = |f: &str| join(&base, f);
        let plan_file = j("plan.json");
        let sub_meter_glob = join(&claude_home, "plugins/store/sub-meter_*.json");
        Paths {
            db: j("usage.db"),
            prices: j("prices.json"),
            prices_local: j("prices.local.json"),
            control: j(".control"),
            clients_file: j("clients.json"),
            update_file: j("update.json"),
            litellm_file: j("prices.litellm.json"),
            reports: join(&claude_home, "reports"),
            settings: settings_file(&home),
            plan_file,
            sub_meter_glob,
            projects,
            projects_dirs,
            codex_dirs: codex
                .iter()
                .flat_map(|h| [join(h, "sessions"), join(h, "archived_sessions")])
                .collect(),
            codex_indexes: codex
                .iter()
                .map(|h| join(h, "session_index.jsonl"))
                .collect(),
            codex_home: codex[0].clone(),
            opencode_dirs: opencode_dirs(&home, "opencode"),
            opencode_agents: opencode_agents(&home, "opencode"),
            kilo_dirs: opencode_dirs(&home, "kilo"),
            kilo_agents: opencode_agents(&home, "kilo"),
            pi_dirs: pi_dirs(&home),
            pi_agents: join(&pi_home(&home), "AGENTS.md"),
            commandcode_dirs: commandcode_dirs(&home),
            commandcode_agents: join3(&home, ".commandcode", "AGENTS.md"),
            claude_home,
            claude_dirs: cd,
            base,
            home,
        }
    }
}

impl Paths {
    /// Transcript folders of every installation seen so far: a second CLAUDE_CONFIG_DIR is not in the
    /// environment of the server another one started.
    pub fn every_projects_dir(&self) -> Vec<String> {
        let mut all = self.projects_dirs.clone();
        let stored: Vec<String> = std::fs::read_to_string(join(&self.base, "claude_dirs.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        for d in stored {
            if !all.contains(&d) && is_dir(&d) {
                all.push(d);
            }
        }
        all
    }

    pub fn remember_projects_dirs(&self) {
        let found: Vec<String> = self
            .every_projects_dir()
            .into_iter()
            .filter(|d| is_dir(d))
            .collect();
        let file = join(&self.base, "claude_dirs.json");
        let text = serde_json::to_string(&found).unwrap_or_default();
        if !found.is_empty() && std::fs::read_to_string(&file).ok().as_deref() != Some(&text) {
            let _ = std::fs::create_dir_all(&self.base);
            let _ = std::fs::write(&file, text);
        }
    }
}

impl Default for Paths {
    fn default() -> Self {
        Self::new()
    }
}

/// Tokenometro data folder (same as Python start.data_dir()).
pub fn data_dir() -> String {
    if cfg!(windows) {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let local = if local.is_empty() {
            join(&home_dir(), "AppData/Local")
        } else {
            local
        };
        join(&local, "tokenometro")
    } else {
        join(&home_dir(), ".local/share/tokenometro")
    }
}

pub fn glob_dir(dir: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            out.push(e.path());
        }
    }
    out
}

/// Files matching a single "*" path component pattern (our own glob for sub-meter_*.json).
pub fn glob_star(pattern: &str) -> Vec<String> {
    let (dir, pat) = match pattern.rfind(['/', '\\']) {
        Some(i) => (&pattern[..i], &pattern[i + 1..]),
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    if let Some((prefix, suffix)) = pat.split_once('*') {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(prefix)
                    && name.ends_with(suffix)
                    && name.len() >= prefix.len() + suffix.len()
                {
                    out.push(e.path().to_string_lossy().into_owned());
                }
            }
        }
    } else if is_dir(dir) {
        let p = join(dir, pat);
        if Path::new(&p).exists() {
            out.push(p);
        }
    }
    out
}
