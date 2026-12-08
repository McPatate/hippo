//! Antigravity CLI (`agy`): one user plugin holding the MCP server, the rules, the hooks and the skill.

use super::HarnessReport;
use anyhow::{Context, Result, bail};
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

fn settings_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".gemini/antigravity-cli/settings.json")
}

fn load_settings() -> Result<Value> {
    let path = settings_path();
    if !path.exists() {
        return Ok(json!({}));
    }
    serde_json::from_str(&std::fs::read_to_string(&path)?)
        .with_context(|| format!("{} is not valid JSON: not touching it", path.display()))
}

/// agy keeps its settings readable by the user only: so does the rewritten file.
fn save_settings(settings: &Value) -> Result<()> {
    let path = settings_path();
    crate::util::atomic_write(&path, pretty(settings).as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn ours(line: Option<&Value>) -> bool {
    line.and_then(|l| l["command"].as_str())
        .is_some_and(super::is_ours)
}

/// The buddy below agy's own status line, or after the user's command if they set one.
///
/// As of agy 1.5.26 the buddy only changes frame when the agent's state changes: `statusLine` has
/// no refresh interval, and an idle TUI doesn't rerun the command (measured over 25 s).
fn connect_statusline(pixel: bool) -> Result<String> {
    let mut settings = load_settings()?;
    let obj = settings
        .as_object_mut()
        .context("settings.json is not a JSON object")?;
    let existing = obj.get("statusLine").filter(|l| l.is_object()).cloned();
    let mut gc = crate::config::GlobalConfig::load()?;
    let theirs = if ours(existing.as_ref()) {
        gc.agy_statusline_backup
            .as_ref()
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
    } else {
        gc.agy_statusline_backup = existing.as_ref().map(serde_json::to_string).transpose()?;
        gc.save()?;
        existing
    };
    let wrapped = theirs.as_ref().and_then(|t| t["command"].as_str());
    let mut line = theirs
        .clone()
        .unwrap_or_else(|| json!({"type": "command", "stack_with_default": true}));
    line["command"] = json!(super::statusline_command(pixel, wrapped));
    if obj.get("statusLine") == Some(&line) {
        return Ok("already set".into());
    }
    obj.insert("statusLine".into(), line);
    save_settings(&settings)?;
    Ok(match wrapped {
        Some(_) => "set, wrapping your existing status line",
        None => "set, below agy's own",
    }
    .into())
}

fn disconnect_statusline() -> Result<String> {
    let mut settings = load_settings()?;
    let Some(obj) = settings
        .as_object_mut()
        .filter(|o| ours(o.get("statusLine")))
    else {
        return Ok("not ours, untouched".into());
    };
    let mut gc = crate::config::GlobalConfig::load()?;
    let what = match gc.agy_statusline_backup.take() {
        Some(b) => {
            obj.insert("statusLine".into(), serde_json::from_str(&b)?);
            "restored your previous status line"
        }
        None => {
            obj.remove("statusLine");
            "removed"
        }
    };
    save_settings(&settings)?;
    gc.save()?;
    Ok(what.into())
}

pub fn connect(statusline: bool, pixel: bool) -> Result<HarnessReport> {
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
        statusline: if statusline {
            connect_statusline(pixel).unwrap_or_else(|e| format!("failed: {e:#}"))
        } else {
            "skipped".into()
        },
    })
}

pub fn disconnect() -> Result<HarnessReport> {
    let dir = plugin_dir();
    let statusline = disconnect_statusline().unwrap_or_else(|e| format!("failed: {e:#}"));
    if !is_ours(&dir) {
        let untouched = || "untouched".to_string();
        return Ok(HarnessReport {
            mcp: "was not registered".into(),
            instructions: untouched(),
            session_start: untouched(),
            skill: untouched(),
            statusline,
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
        statusline,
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
