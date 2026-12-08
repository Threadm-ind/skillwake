//! Prompt-hook adapters for Claude Code (`UserPromptSubmit`), Antigravity (`PreInvocation`), and plain stdin.

use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::config::{CliOverrides, RuntimeConfig, write_atomic_private};
use crate::engine::recall_for_session;
use crate::text::{fnv1a_hex, safe_id, strip_user_request_tags};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookFormat {
    Auto,
    Claude,
    Antigravity,
    Plain,
}

impl HookFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "claude" | "claude-code" | "user-prompt-submit" => Some(Self::Claude),
            "antigravity" | "agy" | "pre-invocation" => Some(Self::Antigravity),
            "plain" | "raw" | "text" => Some(Self::Plain),
            _ => None,
        }
    }
}

fn check_and_update_turn(cfg: &RuntimeConfig, cid: &str, prompt: &str) -> bool {
    if prompt.is_empty() {
        return false;
    }
    let hash = fnv1a_hex(prompt.as_bytes());
    let turn_path = cfg
        .cache_dir
        .join("sessions")
        .join(format!("{}.turn", safe_id(cid)));
    if let Ok(prev) = fs::read_to_string(&turn_path)
        && prev.trim() == hash
    {
        return false;
    }
    let _ = write_atomic_private(&turn_path, hash.as_bytes());
    true
}

fn detect_format(ev: &Value) -> HookFormat {
    if ev.get("conversationId").is_some() || ev.get("lastUserInput").is_some() {
        HookFormat::Antigravity
    } else if ev.get("prompt").is_some()
        || ev.get("hook_event_name").and_then(|v| v.as_str()) == Some("UserPromptSubmit")
    {
        HookFormat::Claude
    } else {
        HookFormat::Plain
    }
}

/// Process a hook payload string and return the exact stdout payload to emit.
pub fn process_hook_input(
    base_overrides: &CliOverrides,
    format: HookFormat,
    stdin_text: &str,
) -> String {
    if format == HookFormat::Plain {
        let cfg = RuntimeConfig::resolve(base_overrides);
        return recall_for_session(&cfg, "", stdin_text);
    }

    let trimmed = stdin_text.trim();
    if trimmed.is_empty() {
        return "{}".to_string();
    }

    let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
        if format == HookFormat::Auto {
            let cfg = RuntimeConfig::resolve(base_overrides);
            return recall_for_session(&cfg, "", trimmed);
        }
        return "{}".to_string();
    };

    let effective = match format {
        HookFormat::Auto => detect_format(&ev),
        other => other,
    };

    let mut overrides = base_overrides.clone();
    if overrides.cwd.is_none()
        && let Some(cwd_str) = ev
            .get("cwd")
            .or_else(|| ev.get("workspaceRoot"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    {
        overrides.cwd = Some(PathBuf::from(cwd_str));
    }
    let cfg = RuntimeConfig::resolve(&overrides);

    match effective {
        HookFormat::Claude => {
            let sid = ev
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            let prompt = ev.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
            let block = recall_for_session(&cfg, sid, prompt);
            if block.is_empty() {
                "{}".to_string()
            } else {
                json!({
                    "hookSpecificOutput": {
                        "hookEventName": "UserPromptSubmit",
                        "additionalContext": block,
                    }
                })
                .to_string()
            }
        }
        HookFormat::Antigravity => {
            let cid = ev
                .get("conversationId")
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            let raw = ev
                .get("lastUserInput")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let prompt = strip_user_request_tags(raw);
            // Fast path: skip tool follow-up invocations on the same user turn.
            if !check_and_update_turn(&cfg, cid, &prompt) {
                return "{}".to_string();
            }
            let block = recall_for_session(&cfg, cid, &prompt);
            if block.is_empty() {
                "{}".to_string()
            } else {
                json!({
                    "injectSteps": [{
                        "systemMessage": {
                            "systemMessage": block,
                        }
                    }]
                })
                .to_string()
            }
        }
        HookFormat::Plain | HookFormat::Auto => {
            let prompt = ev
                .get("prompt")
                .or_else(|| ev.get("lastUserInput"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            recall_for_session(&cfg, "", prompt)
        }
    }
}

pub fn run_hook(overrides: &CliOverrides, format: HookFormat) -> i32 {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        println!("{{}}");
        return 0;
    }
    let out = process_hook_input(overrides, format, &input);
    if !out.is_empty() {
        println!("{out}");
    }
    0
}
