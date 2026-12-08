//! Antigravity CLI (`agy`): one user plugin holding the MCP server, the rules, the hooks and the skill.

use super::HarnessReport;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MANAGED: &str = "Managed by `hippo connect agy`";
const REVIEW: &str = "/hippo review";

fn plugin_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".gemini/config/plugins/hippo")
}

fn is_ours(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("plugin.json")).is_ok_and(|t| t.contains(MANAGED))
}

fn pretty(v: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(v).unwrap())
}

/// The plugin's files, by path in its folder.
fn files() -> Vec<(&'static str, String)> {
    let hippo = |args: &str| format!("{} {args}", super::sh_quote(&super::exe()));
    let hook = |args: &str, timeout: u32| json!({"type": "command", "command": hippo(args), "timeout": timeout});
    vec![
        (
            "plugin.json",
            pretty(&json!({
                "name": "hippo",
                "description": format!("The user's personal, reviewed, long-term memory. {MANAGED}; `hippo disconnect agy` removes it."),
            })),
        ),
        (
            "mcp_config.json",
            pretty(&json!({"mcpServers": {"hippo": {"command": super::exe(), "args": ["mcp"]}}})),
        ),
        (
            "rules/AGENTS.md",
            format!("{}\n", super::instructions("agy")),
        ),
        // agy's tool hooks can't give the model text: what a tool call brings up is held for the
        // next model call, which `PreInvocation` runs before.
        (
            "hooks.json",
            pretty(&json!({"hippo": {
                "SessionStart": [hook("context --agy", 30)],
                "PreInvocation": [hook("match --agy", 5)],
                "PreToolUse": [{"matcher": "*", "hooks": [hook("match --agy", 5)]}],
            }})),
        ),
        ("skills/hippo/SKILL.md", super::chat_skill("agy", REVIEW)),
    ]
}

pub fn available() -> bool {
    super::command_available("agy")
}

pub fn connected() -> bool {
    is_ours(&plugin_dir())
}

pub fn connect() -> Result<HarnessReport> {
    if !available() {
        bail!(
            "Antigravity CLI (`agy`) not found on PATH\n  → Install it, or add the MCP server manually: `hippo mcp`"
        );
    }
    let dir = plugin_dir();
    if dir.exists() && !is_ours(&dir) {
        bail!(
            "{} exists and isn't hippo's: not touching it",
            crate::util::pretty_path(&dir)
        );
    }
    let mut what = vec![];
    for (name, text) in files() {
        let path = dir.join(name);
        what.push(match std::fs::read_to_string(&path) {
            Ok(t) if t == text => "already set",
            Ok(_) => "updated",
            Err(_) => "added",
        });
        if what.last() != Some(&"already set") {
            std::fs::create_dir_all(path.parent().unwrap())?;
            crate::util::atomic_write(&path, text.as_bytes())?;
        }
    }
    let at = |i: usize, more: &str| match what[i] {
        "already set" => what[i].to_string(),
        w => format!("{w}{more}"),
    };
    Ok(HarnessReport {
        mcp: at(1, &format!(" (plugin {})", crate::util::pretty_path(&dir))),
        instructions: at(2, ""),
        session_start: at(3, ""),
        skill: at(4, &format!(": {REVIEW}")),
    })
}

pub fn disconnect() -> Result<HarnessReport> {
    let dir = plugin_dir();
    if !is_ours(&dir) {
        let untouched = || "untouched".to_string();
        return Ok(HarnessReport {
            mcp: "was not registered".into(),
            instructions: untouched(),
            session_start: untouched(),
            skill: untouched(),
        });
    }
    for (name, _) in files() {
        let _ = std::fs::remove_file(dir.join(name));
    }
    // Only folders that are empty now: a file the user added stays.
    for sub in ["skills/hippo", "skills", "rules", ""] {
        let _ = std::fs::remove_dir(dir.join(sub));
    }
    let removed = || "removed".to_string();
    Ok(HarnessReport {
        mcp: removed(),
        instructions: removed(),
        session_start: removed(),
        skill: removed(),
    })
}

/// agy's hook payload, in the shape hippo reads Claude Code's.
pub fn hook(agy: &Value) -> Value {
    let mut hook = json!({
        "harness": "agy",
        "cwd": agy["cwd"],
        "session_id": agy["conversationId"],
        "hook_event_name": agy["hookEventName"],
    });
    match agy["hookEventName"].as_str() {
        Some("SessionStart") => hook["source"] = json!("startup"),
        Some("PreToolUse") => {
            let (call, args) = (&agy["toolCall"], &agy["toolCall"]["args"]);
            // MCP tools all go through one tool: name them as Claude Code does.
            (hook["tool_name"], hook["tool_input"]) = match args["ServerName"].as_str() {
                Some(server) if call["name"] == "call_mcp_tool" => (
                    json!(format!(
                        "mcp__{server}__{}",
                        args["ToolName"].as_str().unwrap_or_default()
                    )),
                    args["Arguments"].clone(),
                ),
                _ => (call["name"].clone(), args.clone()),
            };
        }
        // Before every model call: only the turn's first one follows a prompt.
        Some("PreInvocation") if agy["invocationNum"] == 0 => {
            hook["prompt"] = agy["lastUserInput"].clone()
        }
        _ => {}
    }
    hook
}

/// A hook's answer that puts `text` in the conversation.
pub fn inject(text: &str) -> String {
    json!({"injectSteps": [{"systemMessage": {"systemMessage": text}}]}).to_string()
}
