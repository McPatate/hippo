//! Pi: user MCP config, AGENTS.md instructions, a skill, and an extension for context + footer.

use super::HarnessReport;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::PathBuf;

const EXTENSION: &str = include_str!("pi-extension.ts");
const SKILL: &str = include_str!("pi-skill.md");

fn pi_dir() -> PathBuf {
    if let Ok(d) = std::env::var("PI_CODING_AGENT_DIR") {
        return PathBuf::from(d);
    }
    dirs::home_dir().unwrap_or_default().join(".pi/agent")
}

fn mcp_path() -> PathBuf {
    pi_dir().join("mcp.json")
}

fn extension_path() -> PathBuf {
    pi_dir().join("extensions/hippo.ts")
}

fn skill_path() -> PathBuf {
    pi_dir().join("skills/hippo/SKILL.md")
}

fn desired() -> Value {
    json!({
        "command": super::exe(),
        "args": ["mcp"],
        "exposure": "direct",
        "description": "The user's personal, reviewed, long-term memory",
    })
}

fn load_mcp() -> Result<Value> {
    let path = mcp_path();
    if !path.exists() {
        return Ok(json!({}));
    }
    let text = std::fs::read_to_string(&path)?;
    serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid JSON — not touching it", path.display()))
}

fn save_mcp(value: &Value) -> Result<()> {
    crate::util::atomic_write(
        &mcp_path(),
        format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes(),
    )
}

fn is_ours(value: &Value) -> bool {
    value["args"]
        .as_array()
        .is_some_and(|a| a.len() == 1 && a[0] == "mcp")
        && value["command"].as_str().is_some_and(|c| {
            c == super::exe()
                || std::path::Path::new(c)
                    .file_stem()
                    .is_some_and(|n| n == "hippo")
        })
}

pub fn mcp_connected() -> bool {
    load_mcp()
        .ok()
        .and_then(|v| v["mcpServers"].get("hippo").cloned())
        .is_some_and(|v| is_ours(&v))
}

fn connect_mcp() -> Result<String> {
    let mut doc = load_mcp()?;
    let root = doc
        .as_object_mut()
        .context("mcp.json is not a JSON object")?;
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("mcpServers is not an object")?;
    let existing = servers.get("hippo").cloned();
    if existing.as_ref() == Some(&desired()) {
        return Ok("already connected (user scope)".into());
    }
    let mut gc = crate::config::GlobalConfig::load()?;
    if gc.pi_mcp_backup.is_none()
        && let Some(old) = existing
    {
        gc.pi_mcp_backup = Some(serde_json::to_string(&old)?);
        gc.save()?;
    }
    servers.insert("hippo".into(), desired());
    save_mcp(&doc)?;
    Ok(if gc.pi_mcp_backup.is_some() {
        "updated (user scope; previous entry saved)"
    } else {
        "added (user scope: every project)"
    }
    .into())
}

fn disconnect_mcp() -> Result<String> {
    let mut doc = load_mcp()?;
    let Some(servers) = doc.get_mut("mcpServers").and_then(Value::as_object_mut) else {
        return Ok("was not registered".into());
    };
    if !servers.get("hippo").is_some_and(is_ours) {
        return Ok("not ours, untouched".into());
    }
    servers.remove("hippo");
    let mut gc = crate::config::GlobalConfig::load()?;
    let restored = if let Some(old) = gc.pi_mcp_backup.take() {
        servers.insert(
            "hippo".into(),
            serde_json::from_str(&old).context("saved pi MCP entry is invalid")?,
        );
        true
    } else {
        false
    };
    save_mcp(&doc)?;
    gc.save()?;
    Ok(if restored {
        "removed; restored your previous hippo entry"
    } else {
        "removed (user scope)"
    }
    .into())
}

fn extension(pixel: bool) -> String {
    let json = |s: &str| serde_json::to_string(s).unwrap();
    EXTENSION
        .replace("__HIPPO_EXE__", &json(&super::exe()))
        .replace("__HIPPO_INSTRUCTIONS__", &json(crate::mcp::INSTRUCTIONS))
        .replace("__HIPPO_PIXEL__", if pixel { "true" } else { "false" })
}

/// Claude Code's skill with pi's own way to decide: the survey is the same everywhere.
pub fn skill() -> String {
    let (start, end) = (
        super::SKILL.find("### 1. ").expect("survey heading"),
        super::SKILL.find("### 2. ").expect("decide heading"),
    );
    SKILL.replace("{{survey}}", &super::SKILL[start..end])
}

pub fn available() -> bool {
    super::command_available("pi")
}

pub fn connect(pixel: bool) -> Result<HarnessReport> {
    if !available() {
        bail!(
            "pi CLI not found on PATH\n  → Install pi, or add the MCP server manually: `hippo mcp`"
        );
    }
    Ok(HarnessReport {
        mcp: connect_mcp()?,
        instructions: super::write_instruction_block(
            &pi_dir().join("AGENTS.md"),
            "pi",
            &super::instructions("pi"),
            false,
        )?,
        session_start: super::install_managed(&extension_path(), &extension(pixel), "pi")?,
        skill: super::install_skill(&skill_path(), &skill(), "/skill:hippo review")
            .unwrap_or_else(|e| format!("failed: {e:#}")),
    })
}

pub fn disconnect() -> Result<HarnessReport> {
    Ok(HarnessReport {
        mcp: disconnect_mcp()?,
        instructions: super::remove_instruction_block(&pi_dir().join("AGENTS.md"), "pi", false)?,
        session_start: super::remove_managed(&extension_path(), "pi")?,
        skill: super::remove_skill(&skill_path()).unwrap_or_else(|e| format!("failed: {e:#}")),
    })
}
