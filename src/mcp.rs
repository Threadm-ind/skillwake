//! Minimal zero-dependency stdio MCP server (JSON-RPC 2.0) for clients without prompt hooks.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

use crate::config::RuntimeConfig;
use crate::engine::{is_active, load_or_build_corpus, read_skill_by_name, score_skills};
use crate::text::take_chars;

const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_err(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_text_result(text: String, is_error: bool) -> Value {
    let mut obj = json!({
        "content": [{
            "type": "text",
            "text": text,
        }]
    });
    if is_error && let Some(m) = obj.as_object_mut() {
        m.insert("isError".to_string(), json!(true));
    }
    obj
}

fn tools_schema() -> Value {
    json!({
        "tools": [
            {
                "name": "find_skills",
                "description": "Search dormant and active local Agent Skills (SKILL.md) by keywords, triggers, or /slash name. Strips negative 'NOT for' fences before ranking.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Task keywords, user request, or /skill-name"
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 50,
                            "default": 6,
                            "description": "Maximum number of matching skills to return"
                        },
                        "dormant_only": {
                            "type": "boolean",
                            "default": false,
                            "description": "When true, exclude skills already statically active"
                        }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "read_skill",
                "description": "Load the full SKILL.md instructions for a discovered skill by name.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "description": "Exact skill name or directory name returned by find_skills or list_skills"
                        }
                    },
                    "required": ["name"]
                }
            },
            {
                "name": "list_skills",
                "description": "List all discovered local skills with their active/dormant status and short descriptions.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "dormant_only": {
                            "type": "boolean",
                            "default": false,
                            "description": "When true, list only dormant skills"
                        }
                    }
                }
            }
        ]
    })
}

fn call_tool(cfg: &RuntimeConfig, params: &Value) -> Result<Value, (i64, String)> {
    let Some(tool_name) = params.get("name").and_then(|v| v.as_str()) else {
        return Err((-32602, "missing tool 'name'".to_string()));
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match tool_name {
        "find_skills" => {
            let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
                return Err((-32602, "find_skills requires string 'query'".to_string()));
            };
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).clamp(1, 50))
                .unwrap_or(6);
            let dormant_only = args
                .get("dormant_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let corpus = load_or_build_corpus(cfg);
            let empty = HashSet::new();
            let mut ranked = score_skills(&corpus, query, dormant_only, &empty, true);
            ranked.truncate(limit);

            let items: Vec<Value> = ranked
                .into_iter()
                .map(|s| {
                    let active = is_active(&corpus, s.doc);
                    json!({
                        "name": s.doc.name,
                        "dirName": s.doc.dir_name,
                        "path": s.doc.path,
                        "status": if active { "active" } else { "dormant" },
                        "plugin": s.doc.plugin,
                        "score": s.score,
                        "description": s.doc.desc,
                    })
                })
                .collect();
            let body = serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_string());
            Ok(tool_text_result(body, false))
        }
        "read_skill" => {
            let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
                return Err((-32602, "read_skill requires string 'name'".to_string()));
            };
            match read_skill_by_name(cfg, name) {
                Ok(skill) => {
                    let text = format!(
                        "# Skill: {}\nPath: {}\nDirectory: {}\n\n{}",
                        skill.name, skill.path, skill.skill_dir, skill.content
                    );
                    Ok(tool_text_result(text, false))
                }
                Err(msg) => Ok(tool_text_result(msg, true)),
            }
        }
        "list_skills" => {
            let dormant_only = args
                .get("dormant_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let corpus = load_or_build_corpus(cfg);
            let mut lines = Vec::new();
            for d in &corpus.docs {
                let active = is_active(&corpus, d);
                if dormant_only && active {
                    continue;
                }
                let status = if active { "active" } else { "dormant" };
                let short = if d.desc.chars().count() > 160 {
                    format!("{}…", take_chars(&d.desc, 160).trim_end())
                } else {
                    d.desc.clone()
                };
                lines.push(format!("- {} [{status}] ({}): {short}", d.name, d.path));
            }
            let text = if lines.is_empty() {
                "No skills discovered.".to_string()
            } else {
                lines.join("\n")
            };
            Ok(tool_text_result(text, false))
        }
        other => Err((-32601, format!("unknown tool: {other}"))),
    }
}

/// Handle a single newline-delimited JSON-RPC 2.0 request. Returns `None` for notifications.
pub fn handle_jsonrpc_line(cfg: &RuntimeConfig, line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let req: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_err(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            ));
        }
    };

    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned();

    // JSON-RPC notifications carry no `id` and must not receive a response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap_or(Value::Null);
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let version = if SUPPORTED_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            Some(jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "skillwake",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            ))
        }
        "ping" => Some(jsonrpc_ok(id, json!({}))),
        "tools/list" => Some(jsonrpc_ok(id, tools_schema())),
        "tools/call" => match call_tool(cfg, &params) {
            Ok(res) => Some(jsonrpc_ok(id, res)),
            Err((code, msg)) => Some(jsonrpc_err(id, code, &msg)),
        },
        other => Some(jsonrpc_err(
            id,
            -32601,
            &format!("method not found: {other}"),
        )),
    }
}

pub fn serve_mcp(cfg: &RuntimeConfig) -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if let Some(resp) = handle_jsonrpc_line(cfg, &line)
            && serde_json::to_writer(&mut out, &resp).is_ok()
            && out.write_all(b"\n").is_ok()
        {
            let _ = out.flush();
        }
    }
    0
}
