//! Cross-platform configuration, directory resolution, skills.json parsing, and atomic state I/O.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use regex::Regex;
use serde::Deserialize;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct FileConfig {
    pub dirs: Vec<String>,
    pub plugin_dirs: Vec<String>,
    pub active_dirs: Vec<String>,
    pub active: Vec<String>,
    pub skills_json: Option<String>,
    pub cache_dir: Option<String>,
    pub max_results: Option<usize>,
    pub max_desc_chars: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub dirs: Vec<PathBuf>,
    pub plugin_dirs: Vec<PathBuf>,
    pub active_dirs: Vec<PathBuf>,
    pub active_names: BTreeSet<String>,
    pub skills_json: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub max_results: usize,
    pub max_desc_chars: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub config_path: Option<PathBuf>,
    pub dirs: Vec<PathBuf>,
    pub plugin_dirs: Vec<PathBuf>,
    pub active_dirs: Vec<PathBuf>,
    pub active_names: Vec<String>,
    pub skills_json: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub max_results: Option<usize>,
    pub max_desc_chars: Option<usize>,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(home: &Path, raw: &str) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

pub fn default_config_path(home: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("SKILLWAKE_CONFIG").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("skillwake").join("config.json");
    }
    home.join(".config").join("skillwake").join("config.json")
}

pub fn default_cache_dir(home: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("SKILLWAKE_CACHE_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("skillwake");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
        return PathBuf::from(local).join("skillwake").join("cache");
    }
    home.join(".cache").join("skillwake")
}

fn split_env_paths(key: &str, home: &Path) -> Vec<PathBuf> {
    let Some(raw) = std::env::var_os(key).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    std::env::split_paths(&raw)
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| expand_tilde(home, &p.to_string_lossy()))
        .collect()
}

fn split_env_csv(key: &str) -> Vec<String> {
    let Ok(raw) = std::env::var(key) else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for p in paths {
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

impl RuntimeConfig {
    pub fn resolve(cli: &CliOverrides) -> Self {
        let home = home_dir();
        let cfg_path = cli
            .config_path
            .clone()
            .unwrap_or_else(|| default_config_path(&home));
        let file_cfg: FileConfig = fs::read(&cfg_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();

        // Skill source directories: CLI > env > config file > auto-discovery.
        let mut dirs = Vec::new();
        if !cli.dirs.is_empty() {
            dirs.extend(cli.dirs.iter().cloned());
        } else {
            let env_dirs = split_env_paths("SKILLWAKE_DIRS", &home);
            if !env_dirs.is_empty() {
                dirs.extend(env_dirs);
            } else if !file_cfg.dirs.is_empty() {
                dirs.extend(file_cfg.dirs.iter().map(|s| expand_tilde(&home, s)));
            } else {
                // Project-local skill folders take precedence over user-global ones.
                if let Some(cwd) = &cli.cwd {
                    for rel in [".skillwake/skills", ".claude/skills", ".agents/skills"] {
                        let cand = cwd.join(rel);
                        if cand.is_dir() {
                            dirs.push(cand);
                        }
                    }
                }
                for rel in [".skillwake/skills", ".dormant-skills", ".skills"] {
                    let cand = home.join(rel);
                    if cand.is_dir() {
                        dirs.push(cand);
                    }
                }
                // Fallback so `skillwake find` works out of the box when no dormant dir exists yet.
                if dirs.is_empty() {
                    for rel in [".claude/skills", ".agents/skills", ".codex/skills"] {
                        let cand = home.join(rel);
                        if cand.is_dir() {
                            dirs.push(cand);
                        }
                    }
                }
            }
        }
        let dirs = dedup_paths(dirs);

        let mut plugin_dirs = Vec::new();
        if !cli.plugin_dirs.is_empty() {
            plugin_dirs.extend(cli.plugin_dirs.iter().cloned());
        } else {
            let env_p = split_env_paths("SKILLWAKE_PLUGIN_DIRS", &home);
            if !env_p.is_empty() {
                plugin_dirs.extend(env_p);
            } else {
                plugin_dirs.extend(file_cfg.plugin_dirs.iter().map(|s| expand_tilde(&home, s)));
            }
        }
        let plugin_dirs = dedup_paths(plugin_dirs);

        let mut active_dirs = Vec::new();
        if !cli.active_dirs.is_empty() {
            active_dirs.extend(cli.active_dirs.iter().cloned());
        } else {
            let env_a = split_env_paths("SKILLWAKE_ACTIVE_DIRS", &home);
            if !env_a.is_empty() {
                active_dirs.extend(env_a);
            } else {
                active_dirs.extend(file_cfg.active_dirs.iter().map(|s| expand_tilde(&home, s)));
            }
        }
        let active_dirs = dedup_paths(active_dirs);

        let mut active_names: BTreeSet<String> = file_cfg.active.into_iter().collect();
        active_names.extend(split_env_csv("SKILLWAKE_ACTIVE"));
        active_names.extend(cli.active_names.iter().cloned());

        let skills_json = cli
            .skills_json
            .clone()
            .or_else(|| {
                std::env::var_os("SKILLWAKE_SKILLS_JSON")
                    .filter(|s| !s.is_empty())
                    .map(|s| expand_tilde(&home, &s.to_string_lossy()))
            })
            .or_else(|| {
                file_cfg
                    .skills_json
                    .as_deref()
                    .map(|s| expand_tilde(&home, s))
            });

        let cache_dir = cli
            .cache_dir
            .clone()
            .or_else(|| {
                file_cfg
                    .cache_dir
                    .as_deref()
                    .map(|s| expand_tilde(&home, s))
            })
            .unwrap_or_else(|| default_cache_dir(&home));

        let max_results = cli
            .max_results
            .or_else(|| {
                std::env::var("SKILLWAKE_MAX_RESULTS")
                    .ok()
                    .and_then(|s| s.parse().ok())
            })
            .or(file_cfg.max_results)
            .unwrap_or(4)
            .clamp(1, 20);

        let max_desc_chars = cli
            .max_desc_chars
            .or(file_cfg.max_desc_chars)
            .unwrap_or(240)
            .clamp(40, 2000);

        Self {
            dirs,
            plugin_dirs,
            active_dirs,
            active_names,
            skills_json,
            cache_dir,
            max_results,
            max_desc_chars,
        }
    }
}

pub fn mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|md| md.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn compile_exact_regex(pat: &str) -> Option<Regex> {
    Regex::new(&format!("^(?:{pat})$")).ok()
}

/// Compute skill names already statically loaded by the harness via active_names, active_dirs, or skills.json.
pub fn collect_always_active(cfg: &RuntimeConfig) -> BTreeSet<String> {
    let mut active = cfg.active_names.clone();
    let home = home_dir();

    // 1. Optional Antigravity-compatible skills.json (`entries[].{path, include_only, exclude}`).
    if let Some(skills_json_path) = &cfg.skills_json
        && let Ok(raw) = fs::read(skills_json_path)
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw)
        && let Some(entries) = val.get("entries").and_then(|v| v.as_array())
    {
        for entry in entries {
            let Some(p_str) = entry.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            let p_buf = expand_tilde(&home, p_str);
            let candidates: Vec<String> = if let Ok(rd) = fs::read_dir(&p_buf) {
                rd.flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if !name.starts_with('.') && e.path().join("SKILL.md").is_file() {
                            Some(name)
                        } else {
                            None
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let include_res: Option<Vec<Regex>> = entry
                .get("include_only")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(compile_exact_regex))
                        .collect()
                });
            let exclude_res: Vec<Regex> = entry
                .get("exclude")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().and_then(compile_exact_regex))
                        .collect()
                })
                .unwrap_or_default();

            for cand in candidates {
                let included = match &include_res {
                    Some(inc) => inc.iter().any(|r| r.is_match(&cand)),
                    None => true,
                };
                let excluded = exclude_res.iter().any(|r| r.is_match(&cand));
                if included && !excluded {
                    active.insert(cand);
                }
            }
        }
    }

    // 2. Directories whose skills are already statically active (e.g. ~/.claude/skills).
    for dir in &cfg.active_dirs {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') && e.path().join("SKILL.md").is_file() {
                    active.insert(name);
                }
            }
        }
    }

    active
}

pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !dir.exists() {
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(dir)?;
        } else {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        // Windows cannot rename over an existing file; fall back safely.
        #[cfg(windows)]
        {
            let _ = err;
            let _ = fs::remove_file(path);
            let res = fs::rename(&tmp, path);
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            return res;
        }
        #[cfg(not(windows))]
        {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }
    Ok(())
}

pub fn append_lines_private(path: &Path, lines: &[String]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    for line in lines {
        writeln!(f, "{line}")?;
    }
    Ok(())
}
