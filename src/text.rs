//! Tokenization, YAML frontmatter parsing, negative-fence stripping, and trigger extraction.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use regex::Regex;

const STOP_WORDS: [&str; 214] = [
    "a",
    "an",
    "the",
    "and",
    "or",
    "but",
    "if",
    "then",
    "than",
    "that",
    "this",
    "these",
    "those",
    "there",
    "here",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "am",
    "do",
    "does",
    "did",
    "done",
    "have",
    "has",
    "had",
    "having",
    "can",
    "could",
    "should",
    "would",
    "will",
    "shall",
    "may",
    "might",
    "must",
    "not",
    "no",
    "yes",
    "ok",
    "okay",
    "i",
    "me",
    "my",
    "mine",
    "we",
    "us",
    "our",
    "ours",
    "you",
    "your",
    "yours",
    "he",
    "him",
    "his",
    "she",
    "her",
    "hers",
    "it",
    "its",
    "they",
    "them",
    "their",
    "theirs",
    "who",
    "whom",
    "whose",
    "what",
    "which",
    "when",
    "where",
    "why",
    "how",
    "all",
    "any",
    "both",
    "each",
    "few",
    "more",
    "most",
    "other",
    "some",
    "such",
    "only",
    "own",
    "same",
    "so",
    "too",
    "very",
    "just",
    "also",
    "about",
    "above",
    "after",
    "again",
    "against",
    "as",
    "at",
    "before",
    "below",
    "between",
    "by",
    "down",
    "during",
    "for",
    "from",
    "in",
    "into",
    "of",
    "off",
    "on",
    "out",
    "over",
    "under",
    "until",
    "up",
    "with",
    "without",
    "to",
    "via",
    "per",
    "like",
    "want",
    "wants",
    "wanted",
    "need",
    "needs",
    "needed",
    "make",
    "makes",
    "made",
    "let",
    "lets",
    "get",
    "gets",
    "got",
    "give",
    "gives",
    "take",
    "takes",
    "go",
    "goes",
    "going",
    "come",
    "comes",
    "see",
    "sees",
    "look",
    "looks",
    "know",
    "knows",
    "think",
    "thinks",
    "say",
    "says",
    "said",
    "tell",
    "tells",
    "told",
    "ask",
    "asks",
    "asked",
    "please",
    "thanks",
    "thank",
    "hey",
    "hi",
    "hello",
    "now",
    "new",
    "old",
    "one",
    "two",
    "three",
    "first",
    "last",
    "next",
    "still",
    "already",
    "yet",
    "ever",
    "never",
    "always",
    "often",
    "sometimes",
    "something",
    "anything",
    "nothing",
    "everything",
    "someone",
    "anyone",
    "everyone",
    "thing",
    "things",
    "way",
    "ways",
    "use",
    "uses",
    "used",
    "using",
    "run",
    "runs",
    "running",
    "file",
    "files",
    "bit",
    "bits",
    "lot",
    "lots",
    "etc",
];

const SHORT_DOMAIN_TOKENS: [&str; 14] = [
    "ui", "3d", "2d", "ci", "ai", "db", "pr", "qa", "vr", "go", "js", "ts", "os", "ml",
];

fn stop_set() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| STOP_WORDS.into_iter().collect())
}

fn stem(w: &str) -> String {
    if !w.is_ascii() {
        return w.to_string();
    }
    let n = w.len();
    if n > 5 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if n > 5 && w.ends_with("ing") {
        return w[..w.len() - 3].to_string();
    }
    if n > 4 && w.ends_with("ed") {
        return w[..w.len() - 2].to_string();
    }
    if n > 4 && w.ends_with("es") {
        return w[..w.len() - 2].to_string();
    }
    if n > 3 && w.ends_with('s') && !w.ends_with("ss") {
        return w[..w.len() - 1].to_string();
    }
    w.to_string()
}

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '£' | '$'))
}

/// Keep the original word alongside its stem so a hook can check literal overlap.
pub fn token_forms(lowered: &str) -> impl Iterator<Item = (&str, String)> {
    let stop = stop_set();
    words(lowered).filter_map(move |raw| {
        if raw.chars().count() < 3 || stop.contains(raw) {
            return None;
        }
        let s = stem(raw);
        (s.chars().count() >= 3 && !stop.contains(s.as_str())).then_some((raw, s))
    })
}

pub fn tokens(text: &str) -> Vec<String> {
    token_forms(&text.to_lowercase()).map(|(_, s)| s).collect()
}

pub fn bigrams(toks: &[String]) -> BTreeSet<String> {
    toks.windows(2)
        .map(|w| format!("{} {}", w[0], w[1]))
        .collect()
}

pub fn take_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

pub fn is_short_domain_token(raw: &str) -> bool {
    raw.len() == 2 && SHORT_DOMAIN_TOKENS.contains(&raw)
}

pub fn name_tokens(name: &str, dir_name: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for src in [name, dir_name] {
        for tok in tokens(&src.replace(['-', '_'], " ")) {
            set.insert(tok);
        }
        for raw in src.to_lowercase().split(['-', '_']) {
            if is_short_domain_token(raw) {
                set.insert(raw.to_string());
            }
        }
    }
    set
}

pub fn prompt_short_tokens(lower_prompt: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    for raw in lower_prompt.split(|c: char| !c.is_ascii_alphanumeric()) {
        if is_short_domain_token(raw) {
            set.insert(raw.to_string());
        }
    }
    set
}

pub struct Frontmatter {
    pub name: String,
    pub description: String,
    pub disable_model_invocation: bool,
}

pub fn parse_frontmatter(text: &str) -> Frontmatter {
    let text = text.trim_start_matches('\u{feff}');
    let after_open = if let Some(rest) = text.strip_prefix("---\n") {
        rest
    } else if let Some(rest) = text.strip_prefix("---\r\n") {
        rest
    } else {
        return Frontmatter {
            name: String::new(),
            description: String::new(),
            disable_model_invocation: false,
        };
    };

    let fm_block = if let Some(idx) = after_open.find("\n---\n") {
        &after_open[..idx]
    } else if let Some(idx) = after_open.find("\r\n---\r\n") {
        &after_open[..idx]
    } else if let Some(stripped) = after_open.strip_suffix("\n---") {
        stripped
    } else if let Some(stripped) = after_open.strip_suffix("\r\n---") {
        stripped
    } else {
        return Frontmatter {
            name: String::new(),
            description: String::new(),
            disable_model_invocation: false,
        };
    };

    let lines: Vec<&str> = fm_block.lines().map(|l| l.trim_end_matches('\r')).collect();
    let get = |key: &str| -> String {
        for (idx, line) in lines.iter().enumerate() {
            let Some(rest) = line.strip_prefix(key) else {
                continue;
            };
            let Some(raw_val) = rest.strip_prefix(':') else {
                continue;
            };
            let val = raw_val.trim();
            if matches!(val, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
                let mut parts: Vec<&str> = Vec::new();
                for next in &lines[idx + 1..] {
                    if next.starts_with(' ') || next.starts_with('\t') {
                        let t = next.trim();
                        if !t.is_empty() {
                            parts.push(t);
                        }
                    } else if next.trim().is_empty() {
                        continue;
                    } else {
                        break;
                    }
                }
                return parts.join(" ");
            }
            // Preserve quotes around a trigger at the end of an unquoted description.
            for quote in ['"', '\''] {
                if let Some(inner) = val.strip_prefix(quote).and_then(|v| v.strip_suffix(quote)) {
                    return inner.to_string();
                }
            }
            return val.to_string();
        }
        String::new()
    };

    let flag = get("disable-model-invocation");
    let dmi = flag
        .split_whitespace()
        .next()
        .is_some_and(|v| v.trim_matches(['"', '\'']).eq_ignore_ascii_case("true"));
    Frontmatter {
        name: get("name"),
        description: get("description"),
        disable_model_invocation: dmi,
    }
}

/// Strip negative fence clauses (`NOT for ...`, `Do not use ...`, `Skip <X> for ...`) before indexing.
pub fn positive_description(desc: &str) -> &str {
    static FENCE_RE: OnceLock<Regex> = OnceLock::new();
    let re = FENCE_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s.;—–-])(?:NOT\s+for|Do\s+not\s+use|Skip\s+\S+\s+for)\b")
            .expect("fence regex")
    });
    match re.find(desc) {
        Some(m) => desc[..m.start()].trim(),
        _ => desc.trim(),
    }
}

/// Extract quoted trigger phrases and `/slash` commands from the positive description.
pub fn extract_triggers(pos_desc: &str) -> Vec<String> {
    static SINGLE_RE: OnceLock<Regex> = OnceLock::new();
    static DOUBLE_RE: OnceLock<Regex> = OnceLock::new();
    static PLACEHOLDER_RE: OnceLock<Regex> = OnceLock::new();

    let sre = SINGLE_RE
        .get_or_init(|| Regex::new(r"(?:^|[\s,(/:;])'([^'\n]{3,64})'").expect("single regex"));
    let dre = DOUBLE_RE
        .get_or_init(|| Regex::new(r#"(?:^|[\s,(/:;])"([^"\n]{3,64})""#).expect("double regex"));
    let pre = PLACEHOLDER_RE.get_or_init(|| {
        Regex::new(r"(?:<[^>]+>|\[[^\]]+\]|&lt;[^&]+&gt;)").expect("placeholder regex")
    });

    let mut out = BTreeSet::new();
    for re in [sre, dre] {
        for cap in re.captures_iter(pos_desc) {
            // Check but don't consume the separator: it may start the next match.
            let end = cap.get(0).expect("whole regex match").end();
            if pos_desc[end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && !",).:;!?".contains(c))
            {
                continue;
            }
            let cleaned = pre.replace_all(&cap[1], " ");
            let norm = cleaned
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let trimmed = norm.trim_matches(|c: char| matches!(c, '?' | '!' | '.' | ',' | ':'));
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('/') && trimmed.len() >= 3 {
                out.insert(trimmed.to_string());
                continue;
            }
            if (trimmed.len() >= 6 || trimmed.split_whitespace().any(is_short_domain_token))
                && (trimmed.contains(' ') || trimmed.contains('-'))
            {
                out.insert(trimmed.to_string());
            }
        }
    }
    out.into_iter().collect()
}

pub fn has_word_bounded(haystack: &str, needle: &str) -> bool {
    let Some(first) = needle.chars().next() else {
        return false;
    };
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let idx = start + offset;
        let before = haystack[..idx].chars().next_back();
        let after = haystack[idx + needle.len()..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return true;
        }
        start = idx + first.len_utf8();
    }
    false
}

pub fn extract_slash_commands(lower_prompt: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for word in lower_prompt.split_whitespace() {
        let trimmed =
            word.trim_matches(|c: char| matches!(c, ',' | '.' | ':' | ';' | '!' | '?' | ')' | '('));
        let Some(cmd) = trimmed.strip_prefix('/') else {
            continue;
        };
        if !cmd.is_empty()
            && !cmd.contains('/')
            && cmd
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            out.insert(cmd.to_string());
        }
    }
    out
}

/// Extract inner text when wrapped in `<USER_REQUEST>...</USER_REQUEST>` (Antigravity hooks).
pub fn strip_user_request_tags(raw: &str) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            return after[..end].trim().to_string();
        }
    }
    raw.trim().to_string()
}

/// Non-cryptographic 128-bit FNV-1a hex digest for fast turn-change and cache fingerprinting.
pub fn fnv1a_hex(bytes: &[u8]) -> String {
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut h = OFFSET_BASIS;
    for &b in bytes {
        h ^= b as u128;
        h = h.wrapping_mul(PRIME);
    }
    format!("{h:032x}")
}

/// Sanitize a session or conversation ID into a safe single filename component.
pub fn safe_id(raw: &str) -> String {
    if !raw.is_empty()
        && raw.len() <= 96
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return raw.to_string();
    }
    // A separate namespace avoids collisions with valid IDs and truncated prefixes.
    format!("id.{}", fnv1a_hex(raw.as_bytes()))
}
