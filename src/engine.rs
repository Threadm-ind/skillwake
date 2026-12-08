//! Mtime-cached skill indexer, BM25/IDF + trigger + `/slash` scorer, session dedup, and safe skill reader.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::{
    RuntimeConfig, append_lines_private, collect_always_active, mtime_ns, write_atomic_private,
};
use crate::text::{
    bigrams, extract_slash_commands, extract_triggers, fnv1a_hex, has_word_bounded, name_tokens,
    parse_frontmatter, positive_description, prompt_short_tokens, safe_id, take_chars, tokens,
};

const SKILL_RARE_FRACTION: f64 = 0.08;
const MIN_MULTI_SCORE: f64 = 6.5;
const MIN_SINGLE_SCORE: f64 = 6.8;
const RELATIVE_SCORE_FLOOR: f64 = 0.45;
const CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDoc {
    pub dir_name: String,
    pub name: String,
    pub path: String,
    pub desc: String,
    pub plugin: Option<String>,
    pub disable_model_invocation: bool,
    pub name_toks: BTreeSet<String>,
    pub toks: BTreeSet<String>,
    pub bi: BTreeSet<String>,
    pub triggers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillCorpusCache {
    pub version: u32,
    pub fingerprint: String,
    pub always_active: BTreeSet<String>,
    pub docs: Vec<SkillDoc>,
    pub df: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct ScoredSkill<'a> {
    pub score: f64,
    pub explicit: bool,
    pub doc: &'a SkillDoc,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillContent {
    pub name: String,
    pub dir_name: String,
    pub path: String,
    pub skill_dir: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CorpusStats {
    pub total_skills: usize,
    pub active_skills: usize,
    pub dormant_skills: usize,
    pub total_listing_chars: usize,
    pub active_listing_chars: usize,
    pub saved_chars: usize,
    pub estimated_total_tokens: usize,
    pub estimated_active_tokens: usize,
    pub estimated_saved_tokens: usize,
    pub token_reduction_pct: f64,
    pub cache_path: String,
    pub dirs: Vec<String>,
}

struct DiscoveredSkill {
    dir_name: String,
    skill_md: PathBuf,
    plugin: Option<String>,
    mtime: u128,
}

fn discover_skills(cfg: &RuntimeConfig) -> Vec<DiscoveredSkill> {
    let mut found = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    // 1. Primary skill directories + active directories (earlier dirs win on name collisions).
    for dir in cfg.dirs.iter().chain(cfg.active_dirs.iter()) {
        let Ok(rd) = fs::read_dir(dir) else {
            continue;
        };
        let mut entries: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                let sk = e.path().join("SKILL.md");
                if sk.is_file() { Some((name, sk)) } else { None }
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (dir_name, sk) in entries {
            if !seen_names.insert(dir_name.clone()) {
                continue;
            }
            let mt = mtime_ns(&sk);
            found.push(DiscoveredSkill {
                dir_name,
                skill_md: sk,
                plugin: None,
                mtime: mt,
            });
        }
    }

    // 2. Optional plugin directories (`<plugin_root>/<plugin>/skills/<skill>/SKILL.md`).
    for plugins_dir in &cfg.plugin_dirs {
        let Ok(prd) = fs::read_dir(plugins_dir) else {
            continue;
        };
        let mut plug_dirs: Vec<(String, PathBuf)> = prd
            .flatten()
            .filter_map(|e| {
                let pname = e.file_name().to_string_lossy().into_owned();
                let sdir = e.path().join("skills");
                if !pname.starts_with('.') && sdir.is_dir() {
                    Some((pname, sdir))
                } else {
                    None
                }
            })
            .collect();
        plug_dirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (pname, sdir) in plug_dirs {
            let Ok(srd) = fs::read_dir(&sdir) else {
                continue;
            };
            let mut entries: Vec<(String, PathBuf)> = srd
                .flatten()
                .filter_map(|e| {
                    let sname = e.file_name().to_string_lossy().into_owned();
                    let sk = e.path().join("SKILL.md");
                    if !sname.starts_with('.') && sk.is_file() {
                        Some((sname, sk))
                    } else {
                        None
                    }
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (sname, sk) in entries {
                if !seen_names.insert(sname.clone()) {
                    continue;
                }
                let mt = mtime_ns(&sk);
                found.push(DiscoveredSkill {
                    dir_name: sname,
                    skill_md: sk,
                    plugin: Some(pname.clone()),
                    mtime: mt,
                });
            }
        }
    }

    found
}

fn corpus_fingerprint(cfg: &RuntimeConfig, discovered: &[DiscoveredSkill]) -> String {
    let mut buf = String::with_capacity(discovered.len() * 64 + 256);
    buf.push_str(&format!("v{CACHE_SCHEMA_VERSION}\n"));
    for d in &cfg.dirs {
        buf.push_str("D:");
        buf.push_str(&d.to_string_lossy());
        buf.push('\n');
    }
    for d in &cfg.plugin_dirs {
        buf.push_str("P:");
        buf.push_str(&d.to_string_lossy());
        buf.push('\n');
    }
    for a in &cfg.active_names {
        buf.push_str("A:");
        buf.push_str(a);
        buf.push('\n');
    }
    for ad in &cfg.active_dirs {
        buf.push_str(&format!("AD:{}:{}\n", ad.to_string_lossy(), mtime_ns(ad)));
        if let Ok(rd) = fs::read_dir(ad) {
            let mut names: Vec<String> = rd
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if !n.starts_with('.') && e.path().join("SKILL.md").is_file() {
                        Some(n)
                    } else {
                        None
                    }
                })
                .collect();
            names.sort();
            for n in names {
                buf.push_str("AE:");
                buf.push_str(&n);
                buf.push('\n');
            }
        }
    }
    if let Some(sj) = &cfg.skills_json {
        buf.push_str(&format!("SJ:{}:{}\n", sj.to_string_lossy(), mtime_ns(sj)));
    }
    for item in discovered {
        buf.push_str(&format!(
            "S:{}:{}:{}:{}\n",
            item.dir_name,
            item.skill_md.to_string_lossy(),
            item.plugin.as_deref().unwrap_or(""),
            item.mtime
        ));
    }
    fnv1a_hex(buf.as_bytes())
}

pub fn load_or_build_corpus(cfg: &RuntimeConfig) -> SkillCorpusCache {
    let cache_path = cfg.cache_dir.join("corpus-cache.json");
    let discovered = discover_skills(cfg);
    let fp = corpus_fingerprint(cfg, &discovered);

    if let Ok(bytes) = fs::read(&cache_path)
        && let Ok(cached) = serde_json::from_slice::<SkillCorpusCache>(&bytes)
        && cached.version == CACHE_SCHEMA_VERSION
        && cached.fingerprint == fp
    {
        return cached;
    }

    let always_active = collect_always_active(cfg);
    let mut docs = Vec::with_capacity(discovered.len());
    let mut df: BTreeMap<String, usize> = BTreeMap::new();

    for item in discovered {
        let Ok(raw) = fs::read_to_string(&item.skill_md) else {
            continue;
        };
        let fm = parse_frontmatter(&raw);
        let name = if fm.name.is_empty() {
            item.dir_name.clone()
        } else {
            fm.name
        };
        let desc = fm
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let pos = positive_description(&desc);
        let triggers = extract_triggers(pos);
        let n_toks = name_tokens(&name, &item.dir_name);

        let combined = format!(
            "{} {} {pos}",
            name.replace(['-', '_'], " "),
            item.dir_name.replace(['-', '_'], " ")
        );
        let toks_vec = tokens(&combined);
        let bi = bigrams(&toks_vec);
        let mut uniq: BTreeSet<String> = toks_vec.into_iter().collect();
        for nt in &n_toks {
            uniq.insert(nt.clone());
        }
        for t in &uniq {
            *df.entry(t.clone()).or_insert(0) += 1;
        }

        docs.push(SkillDoc {
            dir_name: item.dir_name,
            name,
            path: item.skill_md.to_string_lossy().into_owned(),
            desc,
            plugin: item.plugin,
            disable_model_invocation: fm.disable_model_invocation,
            name_toks: n_toks,
            toks: uniq,
            bi,
            triggers,
        });
    }

    let built = SkillCorpusCache {
        version: CACHE_SCHEMA_VERSION,
        fingerprint: fp,
        always_active,
        docs,
        df,
    };
    if let Ok(bytes) = serde_json::to_vec(&built) {
        let _ = write_atomic_private(&cache_path, &bytes);
    }
    built
}

pub fn is_active(corpus: &SkillCorpusCache, doc: &SkillDoc) -> bool {
    corpus.always_active.contains(&doc.dir_name) || corpus.always_active.contains(&doc.name)
}

pub fn score_skills<'a>(
    corpus: &'a SkillCorpusCache,
    prompt: &str,
    skip_active: bool,
    seen: &HashSet<String>,
    lenient: bool,
) -> Vec<ScoredSkill<'a>> {
    let n = corpus.docs.len();
    if n == 0 {
        return Vec::new();
    }
    let lower = prompt.to_lowercase();
    let slash_cmds = extract_slash_commands(&lower);
    let q_vec = tokens(prompt);
    let mut qset: BTreeSet<String> = q_vec.iter().cloned().collect();
    for st in prompt_short_tokens(&lower) {
        qset.insert(st);
    }
    let qbi = bigrams(&q_vec);
    let rare_cap = 2.0_f64.max((n as f64) * SKILL_RARE_FRACTION);

    let mut scored: Vec<ScoredSkill<'a>> = Vec::new();

    for d in &corpus.docs {
        if skip_active && is_active(corpus, d) {
            continue;
        }
        if seen.contains(&d.dir_name) {
            continue;
        }

        let name_lo = d.name.to_lowercase();
        let dir_lo = d.dir_name.to_lowercase();

        let mut score = 0.0_f64;
        let mut explicit = false;
        let mut trigger_hit = false;

        // 1. Explicit `/skill` or exact hyphenated skill name.
        if slash_cmds.contains(&name_lo) || slash_cmds.contains(&dir_lo) {
            score += 25.0;
            explicit = true;
        } else if (name_lo.contains('-') && has_word_bounded(&lower, &name_lo))
            || (dir_lo.contains('-') && has_word_bounded(&lower, &dir_lo))
        {
            score += 22.0;
            explicit = true;
        } else if lenient
            && lower.trim().len() >= 2
            && !lower.trim().contains(char::is_whitespace)
            && (name_lo == lower.trim() || dir_lo == lower.trim() || name_lo.contains(lower.trim()))
        {
            score += 18.0;
            explicit = true;
        }

        if d.disable_model_invocation && !explicit && !lenient {
            continue;
        }

        // 2. Quoted trigger phrases from positive description.
        let mut trig_matches = 0usize;
        for tr in &d.triggers {
            let matched = if let Some(cmd) = tr.strip_prefix('/') {
                slash_cmds.contains(cmd)
            } else {
                has_word_bounded(&lower, tr)
            };
            if matched {
                trig_matches += 1;
                if trig_matches == 1 {
                    score += 12.0;
                    trigger_hit = true;
                } else {
                    score += 4.0;
                }
            }
        }

        // 3. Lexical IDF + name-token boost + bigrams over positive description.
        let mut hits = 0usize;
        let mut rare = false;
        for t in &qset {
            if !d.toks.contains(t) {
                continue;
            }
            let f = *corpus.df.get(t).unwrap_or(&1) as f64;
            let idf = (((n + 1) as f64) / f).ln();
            score += idf;
            if d.name_toks.contains(t) && f <= 12.0 {
                score += 2.5;
            }
            hits += 1;
            if f <= rare_cap {
                rare = true;
            }
        }
        for b in &qbi {
            if d.bi.contains(b) {
                score += 1.8;
            }
        }

        let accept = if lenient {
            score > 0.0
        } else if explicit || trigger_hit {
            true
        } else {
            let thresh = if hits >= 2 {
                MIN_MULTI_SCORE
            } else {
                MIN_SINGLE_SCORE
            };
            hits > 0 && rare && score >= thresh
        };

        if accept {
            scored.push(ScoredSkill {
                score: (score * 100.0).round() / 100.0,
                explicit,
                doc: d,
            });
        }
    }

    scored.sort_by(|a, b| {
        b.explicit
            .cmp(&a.explicit)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.doc.dir_name.cmp(&b.doc.dir_name))
    });
    scored
}

/// Recall top dormant skills for a user prompt and record them in per-session dedup state.
pub fn recall_for_session(cfg: &RuntimeConfig, session_id: &str, prompt: &str) -> String {
    let trimmed = prompt.trim();
    if trimmed.is_empty()
        || trimmed.contains("[harness:auto-continue]")
        || (!trimmed.starts_with('/') && trimmed.chars().count() < 8)
    {
        return String::new();
    }

    let corpus = load_or_build_corpus(cfg);
    if corpus.docs.is_empty() {
        return String::new();
    }

    let seen_path = if session_id.is_empty() {
        None
    } else {
        Some(
            cfg.cache_dir
                .join("sessions")
                .join(format!("{}.seen", safe_id(session_id))),
        )
    };
    let seen: HashSet<String> = seen_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();

    let mut ranked = score_skills(&corpus, trimmed, true, &seen, false);
    if let Some(top) = ranked.first() {
        let floor = top.score * RELATIVE_SCORE_FLOOR;
        ranked.retain(|s| s.explicit || s.score >= floor);
    }
    ranked.truncate(cfg.max_results);
    if ranked.is_empty() {
        return String::new();
    }

    if let Some(sp) = &seen_path {
        let new_seen: Vec<String> = ranked.iter().map(|s| s.doc.dir_name.clone()).collect();
        let _ = append_lines_private(sp, &new_seen);
    }

    format_recalled_block(&ranked, cfg.max_desc_chars)
}

pub fn format_recalled_block(ranked: &[ScoredSkill<'_>], max_desc_chars: usize) -> String {
    let mut lines = Vec::with_capacity(ranked.len());
    for item in ranked {
        let d = item.doc;
        let short_desc = if d.desc.chars().count() > max_desc_chars {
            format!("{}…", take_chars(&d.desc, max_desc_chars).trim_end())
        } else {
            d.desc.clone()
        };
        let plug_note = match &d.plugin {
            Some(p) => format!(" [plugin:{p}]"),
            None => String::new(),
        };
        lines.push(format!(
            "- {}{plug_note} ({}): {short_desc}",
            d.name, d.path
        ));
    }

    format!(
        "<recalled-skills>\n\
         Dormant skills matched to this request. If one applies, read its SKILL.md before proceeding. \
         For other dormant skills run: skillwake find <keywords>\n\n\
         {}\n\
         </recalled-skills>",
        lines.join("\n")
    )
}

/// Safely read a `SKILL.md` strictly from the discovered skill catalog (zero path traversal).
pub fn read_skill_by_name(cfg: &RuntimeConfig, query: &str) -> Result<SkillContent, String> {
    let want = query.trim().trim_start_matches('/');
    if want.is_empty() {
        return Err("skill name must not be empty".to_string());
    }
    let corpus = load_or_build_corpus(cfg);
    let want_lo = want.to_lowercase();

    let found = corpus
        .docs
        .iter()
        .find(|d| d.name == want || d.dir_name == want)
        .or_else(|| {
            corpus
                .docs
                .iter()
                .find(|d| d.name.to_lowercase() == want_lo || d.dir_name.to_lowercase() == want_lo)
        })
        .ok_or_else(|| format!("unknown skill: {want}"))?;

    let content = fs::read_to_string(&found.path)
        .map_err(|e| format!("failed to read {}: {e}", found.path))?;
    let skill_dir = PathBuf::from(&found.path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(SkillContent {
        name: found.name.clone(),
        dir_name: found.dir_name.clone(),
        path: found.path.clone(),
        skill_dir,
        content,
    })
}

fn listing_entry_chars(doc: &SkillDoc) -> usize {
    // Typical prompt entry: `- <name> (<path>): <description>\n`
    doc.name.len() + doc.path.len() + doc.desc.len() + 7
}

pub fn compute_stats(cfg: &RuntimeConfig) -> CorpusStats {
    let corpus = load_or_build_corpus(cfg);
    let mut active_skills = 0usize;
    let mut total_listing_chars = 0usize;
    let mut active_listing_chars = 0usize;

    for d in &corpus.docs {
        let chars = listing_entry_chars(d);
        total_listing_chars += chars;
        if is_active(&corpus, d) {
            active_skills += 1;
            active_listing_chars += chars;
        }
    }

    let total_skills = corpus.docs.len();
    let dormant_skills = total_skills.saturating_sub(active_skills);
    let saved_chars = total_listing_chars.saturating_sub(active_listing_chars);
    let estimated_total_tokens = total_listing_chars / 4;
    let estimated_active_tokens = active_listing_chars / 4;
    let estimated_saved_tokens = saved_chars / 4;
    let token_reduction_pct = if total_listing_chars > 0 {
        ((saved_chars as f64) * 1000.0 / (total_listing_chars as f64)).round() / 10.0
    } else {
        0.0
    };

    CorpusStats {
        total_skills,
        active_skills,
        dormant_skills,
        total_listing_chars,
        active_listing_chars,
        saved_chars,
        estimated_total_tokens,
        estimated_active_tokens,
        estimated_saved_tokens,
        token_reduction_pct,
        cache_path: cfg
            .cache_dir
            .join("corpus-cache.json")
            .to_string_lossy()
            .into_owned(),
        dirs: cfg
            .dirs
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    }
}
