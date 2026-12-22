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
    env_or(&format!("TOKENOMETRO_{}", name), default)
}

pub fn base_dir() -> String {
    if let Ok(v) = std::env::var("TOKENOMETRO_HOME") {
        if !v.is_empty() {
            return v;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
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

/// OpenCode's data folder, the same on every system: XDG_DATA_HOME or ~/.local/share, plus the Windows one inside WSL.
pub fn opencode_dirs(home: &str) -> Vec<String> {
    let env = std::env::var("XDG_DATA_HOME").unwrap_or_default();
    let data = if env.is_empty() {
        let mut d = vec![join3(home, ".local", "share")];
        d.extend(windows_homes_from_wsl("/mnt", ".local/share", "opencode"));
        d
    } else {
        vec![expanduser(&env, home)]
    };
    data.iter().map(|d| join(d, "opencode")).collect()
}

/// OpenCode's global rules, in its config folder: XDG_CONFIG_HOME or ~/.config.
pub fn opencode_agents(home: &str) -> String {
    let env = std::env::var("XDG_CONFIG_HOME").unwrap_or_default();
    let config = if env.is_empty() {
        join(home, ".config")
    } else {
        expanduser(&env, home)
    };
    join3(&config, "opencode", "AGENTS.md")
}

pub fn claude_dirs(home: &str) -> Vec<String> {
    let env = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
    let explicit: Vec<String> = env
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| expanduser(p, home))
        .collect();
    let mut dirs = if !explicit.is_empty() {
        explicit
    } else {
        let mut d = vec![join(home, ".config/claude"), join(home, ".claude")];
        d.extend(windows_dirs_from_wsl(home, "/mnt"));
        d
    };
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

impl Paths {
    pub fn new() -> Paths {
        let home = home_dir();
        let base = base_dir();
        let cd = claude_dirs(&home);
        let claude_home = cd
            .iter()
            .find(|d| is_file(&join(d, "settings.json")))
            .cloned()
            .unwrap_or_else(|| cd[0].clone());
        let projects_dirs: Vec<String> = cd.iter().map(|d| join(d, "projects")).collect();
        let projects = projects_dirs[0].clone();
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
            opencode_dirs: opencode_dirs(&home),
            opencode_agents: opencode_agents(&home),
            claude_home,
            claude_dirs: cd,
            base,
            home,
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
