//! `skillwake` — Zero-daemon dormant-skill router for AI coding agents.

mod config;
mod engine;
mod hook;
mod mcp;
mod text;

use std::path::PathBuf;

use serde_json::json;

use crate::config::{CliOverrides, RuntimeConfig, expand_tilde, home_dir};
use crate::engine::{
    compute_stats, is_active, load_or_build_corpus, read_skill_by_name, score_skills,
};
use crate::hook::{HookFormat, run_hook};
use crate::mcp::serve_mcp;
use crate::text::take_chars;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!(
        "\
skillwake {VERSION}: keep Agent Skills (SKILL.md) dormant and wake only what matches

USAGE:
    skillwake hook [auto|claude|antigravity|plain] [OPTIONS]
    skillwake find [--all] [--dormant] [--json] [--limit N] [OPTIONS] <query...>
    skillwake read <skill-name> [--json] [OPTIONS]
    skillwake stats [--json] [OPTIONS]
    skillwake mcp [OPTIONS]

COMMON OPTIONS:
    --dir <PATH>           Folder of dormant skills to index (repeatable)
    --plugin-dir <PATH>    Plugin folder (<dir>/<plugin>/skills/<skill>/SKILL.md)
    --active-dir <PATH>    Folder of always-loaded skills to skip during wake
    --active <NAME>        Skill name already active (repeatable or comma-separated)
    --skills-json <PATH>   Antigravity skills.json (include_only/exclude)
    --config <PATH>        Config file (default: ~/.config/skillwake/config.json)
    --cache-dir <PATH>     Cache/session folder (default: ~/.cache/skillwake)
    --max-results <N>      Max dormant skills woken per turn (default: 4)
    -h, --help             Show this help
    -V, --version          Show version"
    );
}

fn parse_common_flag(
    args: &[String],
    idx: &mut usize,
    overrides: &mut CliOverrides,
) -> Result<bool, String> {
    let home = home_dir();
    let next_val = |flag: &str, i: &mut usize| -> Result<String, String> {
        let Some(v) = args.get(*i + 1) else {
            return Err(format!("{flag} requires a value"));
        };
        *i += 1;
        Ok(v.clone())
    };

    match args[*idx].as_str() {
        "--dir" | "-d" => {
            let v = next_val("--dir", idx)?;
            overrides.dirs.push(expand_tilde(&home, &v));
            Ok(true)
        }
        "--plugin-dir" => {
            let v = next_val("--plugin-dir", idx)?;
            overrides.plugin_dirs.push(expand_tilde(&home, &v));
            Ok(true)
        }
        "--active-dir" => {
            let v = next_val("--active-dir", idx)?;
            overrides.active_dirs.push(expand_tilde(&home, &v));
            Ok(true)
        }
        "--active" => {
            let v = next_val("--active", idx)?;
            for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                overrides.active_names.push(part.to_string());
            }
            Ok(true)
        }
        "--skills-json" => {
            let v = next_val("--skills-json", idx)?;
            overrides.skills_json = Some(expand_tilde(&home, &v));
            Ok(true)
        }
        "--config" => {
            let v = next_val("--config", idx)?;
            overrides.config_path = Some(expand_tilde(&home, &v));
            Ok(true)
        }
        "--cache-dir" => {
            let v = next_val("--cache-dir", idx)?;
            overrides.cache_dir = Some(expand_tilde(&home, &v));
            Ok(true)
        }
        "--cwd" => {
            let v = next_val("--cwd", idx)?;
            overrides.cwd = Some(PathBuf::from(v));
            Ok(true)
        }
        "--max-results" => {
            let v = next_val("--max-results", idx)?;
            let n = v
                .parse::<usize>()
                .map_err(|_| format!("invalid --max-results: {v}"))?;
            overrides.max_results = Some(n);
            Ok(true)
        }
        "--max-desc-chars" => {
            let v = next_val("--max-desc-chars", idx)?;
            let n = v
                .parse::<usize>()
                .map_err(|_| format!("invalid --max-desc-chars: {v}"))?;
            overrides.max_desc_chars = Some(n);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn cmd_hook(args: &[String]) -> i32 {
    let mut format = HookFormat::Auto;
    let mut overrides = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        match parse_common_flag(args, &mut i, &mut overrides) {
            Ok(true) => {}
            Ok(false) => match args[i].as_str() {
                "-h" | "--help" => {
                    print_help();
                    return 0;
                }
                "--format" => {
                    let Some(v) = args.get(i + 1) else {
                        eprintln!("skillwake: --format requires a value");
                        return 2;
                    };
                    let Some(f) = HookFormat::parse(v) else {
                        eprintln!("skillwake: unknown hook format: {v}");
                        return 2;
                    };
                    format = f;
                    i += 1;
                }
                other => {
                    if let Some(f) = HookFormat::parse(other) {
                        format = f;
                    } else {
                        eprintln!("skillwake: unknown argument: {other}");
                        return 2;
                    }
                }
            },
            Err(e) => {
                eprintln!("skillwake: {e}");
                return 2;
            }
        }
        i += 1;
    }
    run_hook(&overrides, format)
}

fn cmd_find(args: &[String]) -> i32 {
    let mut show_all = false;
    let mut dormant_only = false;
    let mut as_json = false;
    let mut limit: usize = 8;
    let mut overrides = CliOverrides::default();
    let mut query_parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match parse_common_flag(args, &mut i, &mut overrides) {
            Ok(true) => {}
            Ok(false) => match args[i].as_str() {
                "--all" => show_all = true,
                "--dormant" | "--dormant-only" => dormant_only = true,
                "--json" => as_json = true,
                "--limit" | "-n" => {
                    let Some(val) = args.get(i + 1) else {
                        eprintln!("skillwake: --limit requires a value");
                        return 2;
                    };
                    match val.parse::<usize>() {
                        Ok(n) => limit = n.clamp(1, 500),
                        Err(_) => {
                            eprintln!("skillwake: invalid --limit: {val}");
                            return 2;
                        }
                    }
                    i += 1;
                }
                "-h" | "--help" => {
                    print_help();
                    return 0;
                }
                other => query_parts.push(other.to_string()),
            },
            Err(e) => {
                eprintln!("skillwake: {e}");
                return 2;
            }
        }
        i += 1;
    }

    if overrides.cwd.is_none() {
        overrides.cwd = std::env::current_dir().ok();
    }
    let cfg = RuntimeConfig::resolve(&overrides);
    let corpus = load_or_build_corpus(&cfg);
    let query = query_parts.join(" ");

    let items: Vec<(f64, &crate::engine::SkillDoc)> = if show_all || query.trim().is_empty() {
        corpus
            .docs
            .iter()
            .filter(|d| !dormant_only || !is_active(&corpus, d))
            .map(|d| (0.0, d))
            .collect()
    } else {
        let mut ranked = score_skills(&corpus, &query, dormant_only, true);
        ranked.truncate(limit);
        ranked.into_iter().map(|s| (s.score, s.doc)).collect()
    };

    if as_json {
        let out: Vec<_> = items
            .iter()
            .map(|(score, d)| {
                let active = is_active(&corpus, d);
                json!({
                    "name": d.name,
                    "dirName": d.dir_name,
                    "path": d.path,
                    "status": if active { "active" } else { "dormant" },
                    "plugin": d.plugin,
                    "score": score,
                    "description": d.desc,
                })
            })
            .collect();
        if let Ok(s) = serde_json::to_string_pretty(&out) {
            println!("{s}");
        }
        return 0;
    }

    if items.is_empty() {
        if query.trim().is_empty() {
            println!(
                "No skills discovered. Pass --dir <path> or configure ~/.config/skillwake/config.json."
            );
        } else {
            println!("No skills matched query: {query}");
        }
        return 0;
    }

    for (score, d) in items {
        let status = if is_active(&corpus, d) {
            "active".to_string()
        } else if let Some(p) = &d.plugin {
            format!("dormant,plugin:{p}")
        } else {
            "dormant".to_string()
        };
        let short_desc = if d.desc.chars().count() > 160 {
            format!("{}…", take_chars(&d.desc, 160).trim_end())
        } else {
            d.desc.clone()
        };
        if score > 0.0 {
            println!(
                "{} [{status}, {score:.1}] ({}) — {short_desc}",
                d.name, d.path
            );
        } else {
            println!("{} [{status}] ({}) — {short_desc}", d.name, d.path);
        }
    }
    0
}

fn cmd_read(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut overrides = CliOverrides::default();
    let mut name: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match parse_common_flag(args, &mut i, &mut overrides) {
            Ok(true) => {}
            Ok(false) => match args[i].as_str() {
                "--json" => as_json = true,
                "-h" | "--help" => {
                    print_help();
                    return 0;
                }
                other => {
                    if name.is_none() {
                        name = Some(other.to_string());
                    } else {
                        eprintln!("skillwake: unexpected argument: {other}");
                        return 2;
                    }
                }
            },
            Err(e) => {
                eprintln!("skillwake: {e}");
                return 2;
            }
        }
        i += 1;
    }

    let Some(skill_name) = name else {
        eprintln!("skillwake: read requires a <skill-name>");
        return 2;
    };
    if overrides.cwd.is_none() {
        overrides.cwd = std::env::current_dir().ok();
    }
    let cfg = RuntimeConfig::resolve(&overrides);
    match read_skill_by_name(&cfg, &skill_name) {
        Ok(skill) => {
            if as_json {
                if let Ok(s) = serde_json::to_string_pretty(&skill) {
                    println!("{s}");
                }
            } else {
                print!("{}", skill.content);
            }
            0
        }
        Err(msg) => {
            eprintln!("skillwake: {msg}");
            1
        }
    }
}

fn cmd_stats(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut overrides = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        match parse_common_flag(args, &mut i, &mut overrides) {
            Ok(true) => {}
            Ok(false) => match args[i].as_str() {
                "--json" => as_json = true,
                "-h" | "--help" => {
                    print_help();
                    return 0;
                }
                other => {
                    eprintln!("skillwake: unknown argument: {other}");
                    return 2;
                }
            },
            Err(e) => {
                eprintln!("skillwake: {e}");
                return 2;
            }
        }
        i += 1;
    }
    if overrides.cwd.is_none() {
        overrides.cwd = std::env::current_dir().ok();
    }
    let cfg = RuntimeConfig::resolve(&overrides);
    let st = compute_stats(&cfg);

    if as_json {
        if let Ok(s) = serde_json::to_string_pretty(&st) {
            println!("{s}");
        }
        return 0;
    }

    println!("Skills discovered: {}", st.total_skills);
    println!("  Always active:   {}", st.active_skills);
    println!("  Dormant:         {}", st.dormant_skills);
    println!(
        "Estimated startup listing: ~{} tok total -> ~{} tok active (saving ~{} tok / {:.1}%)",
        st.estimated_total_tokens,
        st.estimated_active_tokens,
        st.estimated_saved_tokens,
        st.token_reduction_pct
    );
    println!("Cache: {}", st.cache_path);
    0
}

fn cmd_mcp(args: &[String]) -> i32 {
    let mut overrides = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        match parse_common_flag(args, &mut i, &mut overrides) {
            Ok(true) => {}
            Ok(false) => match args[i].as_str() {
                "-h" | "--help" => {
                    print_help();
                    return 0;
                }
                other => {
                    eprintln!("skillwake: unknown argument: {other}");
                    return 2;
                }
            },
            Err(e) => {
                eprintln!("skillwake: {e}");
                return 2;
            }
        }
        i += 1;
    }
    if overrides.cwd.is_none() {
        overrides.cwd = std::env::current_dir().ok();
    }
    let cfg = RuntimeConfig::resolve(&overrides);
    serve_mcp(&cfg)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help();
        std::process::exit(0);
    };

    let code = match cmd {
        "hook" => cmd_hook(&args[1..]),
        "find" | "search" => cmd_find(&args[1..]),
        "read" | "get" => cmd_read(&args[1..]),
        "stats" => cmd_stats(&args[1..]),
        "mcp" | "serve-mcp" => cmd_mcp(&args[1..]),
        "-h" | "--help" | "help" => {
            print_help();
            0
        }
        "-V" | "--version" | "version" => {
            println!("skillwake {VERSION}");
            0
        }
        other => {
            eprintln!("skillwake: unknown subcommand '{other}'. Run `skillwake --help`.");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::engine::recall_for_session;
    use crate::hook::process_hook_input;
    use crate::mcp::handle_jsonrpc_line;
    use crate::text::{parse_frontmatter, positive_description};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "skillwake-test-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let skills_dir = root.join("skills");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&skills_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        (root, skills_dir, cache_dir)
    }

    fn write_skill(dir: &Path, name: &str, body: &str) {
        let sdir = dir.join(name);
        fs::create_dir_all(&sdir).unwrap();
        fs::write(sdir.join("SKILL.md"), body).unwrap();
    }

    fn populate_fixture_library(skills_dir: &Path) {
        write_skill(
            skills_dir,
            "minimal-code",
            "---\nname: minimal-code\ndescription: >\n  Always-on coding minimalism and YAGNI discipline.\n---\n# Minimal Code\n",
        );
        write_skill(
            skills_dir,
            "kitchen-cgi",
            "---\nname: kitchen-cgi\ndescription: Use for photorealistic kitchen cabinet renders and lighting passes. Not for floor-plan walkthroughs (use floorplan-tour).\n---\n# Kitchen CGI\n",
        );
        write_skill(
            skills_dir,
            "floorplan-tour",
            "---\nname: floorplan-tour\ndescription: Use when turning a 2D floor plan into a walkable 3D browser walkthrough. Not for kitchen cabinet renders (use kitchen-cgi).\n---\n# Floorplan Tour\n",
        );
        write_skill(
            skills_dir,
            "ship-check",
            "---\nname: ship-check\ndescription: >-\n  Use when the user asks 'ship check', 'anything unpushed?', 'end of night check'.\n  Report-only git status sweep. NOT for CI pipelines (release-ci).\n---\n# Ship Check\n",
        );
        write_skill(
            skills_dir,
            "manual-migration",
            "---\nname: manual-migration\ndisable-model-invocation: true\ndescription: Run destructive database schema migrations against staging.\n---\n# Manual Migration\n",
        );
        // Add padding skills so IDF behaves like a realistic multi-skill library.
        for i in 0..25 {
            write_skill(
                skills_dir,
                &format!("routine-helper-{i}"),
                &format!(
                    "---\nname: routine-helper-{i}\ndescription: Generic maintenance checklist number {i} for routine chores.\n---\n# Helper {i}\n"
                ),
            );
        }
    }

    #[test]
    fn negative_fence_and_multiline_frontmatter() {
        let d = "Use for kitchen cabinet renders. Not for floor-plan walkthroughs (use floorplan-tour).";
        let pos = positive_description(d);
        assert_eq!(pos, "Use for kitchen cabinet renders.");
        assert!(!pos.contains("floorplan-tour"));

        let fm = parse_frontmatter(
            "---\nname: demo\ndisable-model-invocation: true\ndescription: >-\n  Line one\n  line two.\n---\nBody\n",
        );
        assert_eq!(fm.name, "demo");
        assert_eq!(fm.description, "Line one line two.");
        assert!(fm.disable_model_invocation);
    }

    #[test]
    fn recall_respects_fences_triggers_active_and_dmi() {
        let (root, skills_dir, cache_dir) = temp_workspace("recall");
        populate_fixture_library(&skills_dir);

        let skills_json = root.join("skills.json");
        fs::write(
            &skills_json,
            json!({
                "entries": [{
                    "path": skills_dir.to_string_lossy(),
                    "include_only": ["minimal-code"]
                }]
            })
            .to_string(),
        )
        .unwrap();

        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            skills_json: Some(skills_json),
            cache_dir: Some(cache_dir),
            ..Default::default()
        });

        // 1. Negative fence respected: floorplan-tour wakes, kitchen-cgi does not leak.
        let r1 = recall_for_session(
            &cfg,
            "s1",
            "turn this 2D floor plan into a walkable 3D browser walkthrough",
        );
        assert!(r1.contains("- floorplan-tour "), "got: {r1}");
        assert!(!r1.contains("- kitchen-cgi "), "fence leaked: {r1}");

        // 2. Quoted trigger + multiline YAML description.
        let r2 = recall_for_session(
            &cfg,
            "s2",
            "can we run an end of night check for anything unpushed?",
        );
        assert!(r2.contains("- ship-check "), "got: {r2}");

        // 3. Explicit slash command wakes short command.
        let r3 = recall_for_session(&cfg, "s3", "/ship-check");
        assert!(r3.contains("- ship-check "), "got: {r3}");

        // 4. Statically active skill (`minimal-code`) is never duplicated.
        let r4 = recall_for_session(&cfg, "s4", "/minimal-code");
        assert!(r4.is_empty(), "active skill duplicated: {r4}");

        // 5. disable-model-invocation blocked on fuzzy prompt, allowed on explicit /name.
        let r5a = recall_for_session(&cfg, "s5", "run destructive database schema migrations");
        assert!(!r5a.contains("manual-migration"), "dmi leaked: {r5a}");
        let r5b = recall_for_session(&cfg, "s5", "/manual-migration");
        assert!(
            r5b.contains("manual-migration"),
            "explicit slash missed dmi: {r5b}"
        );

        // 6. Anti-noise: unrelated casual prompt returns empty.
        let r6 = recall_for_session(&cfg, "s6", "fix a small typo in the readme");
        assert!(r6.is_empty(), "unexpected noise: {r6}");

        // 7. Session dedup: repeating prompt in same session does not re-inject.
        let r7 = recall_for_session(&cfg, "s2", "anything unpushed?");
        assert!(r7.is_empty(), "dedup failed: {r7}");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn manual_skills_require_slash_even_if_mentioned_by_name() {
        let (root, skills_dir, cache_dir) = temp_workspace("manual");
        write_skill(
            &skills_dir,
            "manual-migration",
            "---\nname: manual-migration\ndisable-model-invocation: true # manual only\ndescription: Use 'apply changes' for database migrations.\n---\n",
        );
        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        for prompt in [
            "explain manual-migration",
            "apply changes",
            "read docs/manual-migration",
        ] {
            assert!(recall_for_session(&cfg, "", prompt).is_empty(), "{prompt}");
        }
        assert!(recall_for_session(&cfg, "", "/manual-migration").contains("- manual-migration "));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn short_triggers_work_and_negative_phrases_never_trigger() {
        let (root, skills_dir, cache_dir) = temp_workspace("phrases");
        write_skill(
            &skills_dir,
            "publish",
            "---\nname: publish\ndescription: Use 'go live'. NOT for 'update database'.\n---\n",
        );
        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        assert!(recall_for_session(&cfg, "", "update database").is_empty());
        assert!(recall_for_session(&cfg, "", "go live").contains("- publish "));
        assert!(recall_for_session(&cfg, "", "go").is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn short_and_adjacent_quoted_triggers_are_independent() {
        let triggers = crate::text::extract_triggers("Use 'do qa','next task' or \"go live\".");
        assert_eq!(triggers, ["do qa", "go live", "next task"]);
    }

    #[test]
    fn incidental_description_stems_do_not_wake_a_specialist() {
        let (root, skills_dir, cache_dir) = temp_workspace("stems");
        write_skill(
            &skills_dir,
            "rust-craft",
            "---\ndescription: Cargo.toml, Result types and testing in an app backend.\n---\n",
        );
        // Two skills mention tests, seven mention apps. Cargo and Result are unique.
        for i in 1..40 {
            let desc = match i {
                1 => "Test an app",
                2..=6 => "App design",
                _ => "Routine maintenance",
            };
            write_skill(
                &skills_dir,
                &format!("helper-{i}"),
                &format!("---\ndescription: {desc}\n---\n"),
            );
        }
        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        for prompt in ["test the app", "check the test results"] {
            assert!(
                !recall_for_session(&cfg, "", prompt).contains("- rust-craft "),
                "{prompt}"
            );
        }
        for prompt in ["run cargo test", "Rust testing", "Result types"] {
            assert!(
                recall_for_session(&cfg, "", prompt).contains("- rust-craft "),
                "{prompt}"
            );
        }
        assert!(recall_for_session(&cfg, "", "test the app").contains("- helper-1 "));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn slash_wins_over_name_mentions_and_aliases_share_one_slot() {
        let (root, skills_dir, cache_dir) = temp_workspace("aliases");
        for alias in ["first", "second"] {
            write_skill(
                &skills_dir,
                alias,
                "---\nname: publish\ndescription: Use 'go live'.\n---\n",
            );
        }
        write_skill(
            &skills_dir,
            "release-notes",
            "---\ndescription: Use 'release notes' for releases.\n---\n",
        );
        let mut cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        assert_eq!(
            recall_for_session(&cfg, "s", "go live")
                .matches("- publish ")
                .count(),
            1
        );
        assert!(recall_for_session(&cfg, "s", "/second").is_empty());
        cfg.max_results = 1;
        let r = recall_for_session(
            &cfg,
            "",
            "/publish and write release notes using release-notes",
        );
        assert!(r.contains("- publish "), "{r}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trigger_boundaries_respect_multibyte_characters() {
        use crate::text::{has_word_bounded, tokens};
        assert_eq!(tokens("Étude rapide"), ["étude", "rapide"]);
        assert_eq!(tokens("préétude rapide"), ["préétude", "rapide"]);
        assert!(!has_word_bounded("xétude rapide", "étude rapide"));
        assert!(!has_word_bounded("préétude rapide", "étude rapide"));
        assert!(!has_word_bounded("étude rapideß", "étude rapide"));
        assert!(has_word_bounded(
            "xétude rapide, puis étude rapide.",
            "étude rapide"
        ));
    }

    #[test]
    fn repeating_a_prompt_does_not_promote_the_next_best_match() {
        let (root, skills_dir, cache_dir) = temp_workspace("ranking");
        for name in ["first", "second"] {
            write_skill(
                &skills_dir,
                name,
                "---\ndescription: Use 'review my work' to inspect a project.\n---\n",
            );
        }
        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            max_results: Some(1),
            ..Default::default()
        });
        let prompt = "review my work";
        assert!(recall_for_session(&cfg, "id", prompt).contains("- first "));
        assert!(recall_for_session(&cfg, "id", prompt).is_empty());
        assert!(recall_for_session(&cfg, "id", "/second").contains("- second "));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn hook_sessions_are_isolated_even_with_missing_or_similar_ids() {
        let (root, skills_dir, cache_dir) = temp_workspace("sessions");
        write_skill(&skills_dir, "demo", "---\nname: demo\n---\n");
        let cli = CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        };
        for event in [
            json!({"prompt": "/demo"}),
            json!({"lastUserInput": "/demo"}),
            json!({"prompt": "/demo", "session_id": "team:1"}),
            json!({"prompt": "/demo", "session_id": "team/1"}),
        ] {
            let wake = || process_hook_input(&cli, HookFormat::Auto, &event.to_string());
            assert!(wake().contains("- demo "), "{event}");
            assert_eq!(wake() == "{}", event.get("session_id").is_some(), "{event}");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn two_folder_active_and_dormant_stats_and_recall() {
        let (root, dormant_dir, cache_dir) = temp_workspace("twofolder");
        let active_dir = root.join("active");
        fs::create_dir_all(&active_dir).unwrap();

        write_skill(
            &active_dir,
            "core-git",
            "---\nname: core-git\ndescription: Everyday git commit and branch discipline.\n---\n# Core Git\n",
        );
        populate_fixture_library(&dormant_dir);

        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![dormant_dir],
            active_dirs: vec![active_dir.clone()],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });

        let st = compute_stats(&cfg);
        assert_eq!(st.active_skills, 1);
        assert_eq!(st.dormant_skills, 30);
        assert_eq!(st.total_skills, 31);
        assert!(
            st.token_reduction_pct > 90.0,
            "got: {}",
            st.token_reduction_pct
        );

        // Active-dir skill is skipped by dormant recall.
        assert!(recall_for_session(&cfg, "tf1", "/core-git").is_empty());
        // Dormant-dir skill still wakes normally.
        assert!(recall_for_session(&cfg, "tf2", "/ship-check").contains("- ship-check "));

        // The host can expose the same skill under a different folder name.
        write_skill(&active_dir, "shortcut", "---\nname: ship-check\n---\n");
        assert!(recall_for_session(&cfg, "tf3", "/ship-check").is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_detects_size_changes_even_when_the_timestamp_is_preserved() {
        let (root, skills_dir, cache_dir) = temp_workspace("edit");
        write_skill(
            &skills_dir,
            "demo",
            "---\ndescription: Use 'old trigger'.\n---\n",
        );
        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir.clone()],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        let md = skills_dir.join("demo/SKILL.md");
        let stamp = md.metadata().unwrap().modified().unwrap();
        assert!(recall_for_session(&cfg, "", "old trigger").contains("- demo "));
        write_skill(
            &skills_dir,
            "demo",
            "---\ndescription: Use 'updated phrase'.\n---\n",
        );
        fs::File::options()
            .write(true)
            .open(md)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert!(recall_for_session(&cfg, "", "old trigger").is_empty());
        assert!(recall_for_session(&cfg, "", "updated phrase").contains("- demo "));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_invalidates_on_skill_add_and_delete() {
        let (root, skills_dir, cache_dir) = temp_workspace("cache");
        populate_fixture_library(&skills_dir);

        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir.clone()],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });
        let c1 = load_or_build_corpus(&cfg);
        assert_eq!(c1.docs.len(), 30);

        write_skill(
            &skills_dir,
            "fresh-deploy",
            "---\nname: fresh-deploy\ndescription: Deploy Kubernetes clusters via Helm charts.\n---\n# Deploy\n",
        );
        let c2 = load_or_build_corpus(&cfg);
        assert_eq!(c2.docs.len(), 31);
        assert!(c2.docs.iter().any(|d| d.name == "fresh-deploy"));

        fs::remove_dir_all(skills_dir.join("fresh-deploy")).unwrap();
        let c3 = load_or_build_corpus(&cfg);
        assert_eq!(c3.docs.len(), 30);
        assert!(!c3.docs.iter().any(|d| d.name == "fresh-deploy"));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn hook_adapters_claude_and_antigravity() {
        let (root, skills_dir, cache_dir) = temp_workspace("hooks");
        populate_fixture_library(&skills_dir);

        let overrides = CliOverrides {
            dirs: vec![skills_dir],
            cache_dir: Some(cache_dir),
            ..Default::default()
        };

        // Claude Code UserPromptSubmit payload.
        let claude_in = json!({
            "session_id": "claude-1",
            "hook_event_name": "UserPromptSubmit",
            "prompt": "turn this 2D floor plan into a walkable browser walkthrough"
        })
        .to_string();
        let claude_out: serde_json::Value = serde_json::from_str(&process_hook_input(
            &overrides,
            HookFormat::Auto,
            &claude_in,
        ))
        .unwrap();
        assert_eq!(
            claude_out["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert!(
            claude_out["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("floorplan-tour")
        );

        // Antigravity PreInvocation payload with <USER_REQUEST> + same-turn fast path.
        let agy_in = json!({
            "conversationId": "agy-1",
            "lastUserInput": "<USER_REQUEST>\ncan we do an end of night check?\n</USER_REQUEST>"
        })
        .to_string();
        let agy_out1: serde_json::Value =
            serde_json::from_str(&process_hook_input(&overrides, HookFormat::Auto, &agy_in))
                .unwrap();
        assert!(
            agy_out1["injectSteps"][0]["systemMessage"]["systemMessage"]
                .as_str()
                .unwrap()
                .contains("ship-check")
        );
        // Repeating the exact same turn hits the fast path and returns `{}`.
        let agy_out2: serde_json::Value =
            serde_json::from_str(&process_hook_input(&overrides, HookFormat::Auto, &agy_in))
                .unwrap();
        assert_eq!(agy_out2, json!({}));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mcp_lifecycle_and_path_traversal_blocked() {
        let (root, skills_dir, cache_dir) = temp_workspace("mcp");
        populate_fixture_library(&skills_dir);

        let cfg = RuntimeConfig::resolve(&CliOverrides {
            dirs: vec![skills_dir.clone()],
            cache_dir: Some(cache_dir),
            ..Default::default()
        });

        // 1. initialize
        let init = handle_jsonrpc_line(
            &cfg,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "skillwake");
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

        // 2. notification returns None
        assert!(
            handle_jsonrpc_line(
                &cfg,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            )
            .is_none()
        );

        // 3. tools/list exposes 3 lean tools
        let list =
            handle_jsonrpc_line(&cfg, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 3);

        // 4. find_skills: multi-word query ranks compound match above single-word skill name.
        write_skill(
            &skills_dir,
            "walkthrough",
            "---\nname: walkthrough\ndescription: Record a narrated screen walkthrough video for shipped work.\n---\n# Walkthrough\n",
        );
        let find = handle_jsonrpc_line(
            &cfg,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_skills","arguments":{"query":"floor plan walkthrough"}}}"#,
        )
        .unwrap();
        let find_items: Vec<serde_json::Value> =
            serde_json::from_str(find["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(find_items[0]["name"], "floorplan-tour");

        // 5. read_skill valid
        let read_ok = handle_jsonrpc_line(
            &cfg,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"read_skill","arguments":{"name":"ship-check"}}}"#,
        )
        .unwrap();
        assert_eq!(read_ok["result"].get("isError"), None);
        assert!(
            read_ok["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("# Ship Check")
        );

        // 6. read_skill path traversal rejected with isError: true
        let read_bad = handle_jsonrpc_line(
            &cfg,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"read_skill","arguments":{"name":"../../etc/passwd"}}}"#,
        )
        .unwrap();
        assert_eq!(read_bad["result"]["isError"], true);

        let _ = fs::remove_dir_all(root);
    }
}
