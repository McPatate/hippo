//! OpenCode: a plugin that registers the MCP server and gives each session its instructions,
//! memory index and triggered memories, a status line in the TUI, and the skill.

use super::HarnessReport;
use anyhow::{Result, bail};
use std::path::PathBuf;

const PLUGIN: &str = include_str!("opencode-plugin.ts");
const TUI: &str = include_str!("opencode-tui.tsx");
const REVIEW: &str = "/hippo review";

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
        .join("opencode")
}

fn plugin_path() -> PathBuf {
    config_dir().join("plugins/hippo/index.ts")
}

fn tui_path() -> PathBuf {
    config_dir().join("plugins/hippo/tui.tsx")
}

fn skill_path() -> PathBuf {
    config_dir().join("skills/hippo/SKILL.md")
}

fn fill(template: &str, pixel: bool) -> String {
    let json = |s: &str| serde_json::to_string(s).unwrap();
    template
        .replace("__HIPPO_EXE__", &json(&super::exe()))
        .replace("__HIPPO_PIXEL__", if pixel { "true" } else { "false" })
        .replace(
            "__HIPPO_INSTRUCTIONS__",
            &json(&super::instructions("opencode")),
        )
}

pub fn available() -> bool {
    super::command_available("opencode")
}

pub fn connected() -> bool {
    std::fs::read_to_string(plugin_path())
        .is_ok_and(|t| t.contains("Managed by `hippo connect opencode`"))
}

pub fn connect(statusline: bool, pixel: bool) -> Result<HarnessReport> {
    if !available() {
        bail!(
            "OpenCode CLI (`opencode`) not found on PATH\n  → Install OpenCode, or add the MCP server manually: `hippo mcp`"
        );
    }
    std::fs::create_dir_all(plugin_path().parent().unwrap())?;
    let plugin = super::install_managed(&plugin_path(), &fill(PLUGIN, pixel), "opencode")?;
    let by_plugin = |what: &str| match plugin.as_str() {
        "added" | "updated" => format!("{plugin} ({what})"),
        _ => plugin.clone(),
    };
    Ok(HarnessReport {
        mcp: by_plugin(&format!(
            "registered by the plugin in {}",
            crate::util::pretty_path(plugin_path().parent().unwrap())
        )),
        instructions: by_plugin("given to each session with its memory index"),
        session_start: by_plugin("memory index at a session's first prompt; triggered memories"),
        skill: super::install_skill(
            &skill_path(),
            &super::chat_skill("OpenCode", REVIEW),
            REVIEW,
        )
        .unwrap_or_else(|e| format!("failed: {e:#}")),
        statusline: if statusline {
            super::install_managed(&tui_path(), &fill(TUI, pixel), "opencode")?
        } else {
            super::remove_managed(&tui_path(), "opencode")?;
            "skipped".into()
        },
    })
}

pub fn disconnect() -> Result<HarnessReport> {
    let statusline = super::remove_managed(&tui_path(), "opencode")?;
    let plugin = super::remove_managed(&plugin_path(), "opencode")?;
    let _ = std::fs::remove_dir(plugin_path().parent().unwrap()); // only if now empty
    Ok(HarnessReport {
        mcp: plugin.clone(),
        instructions: plugin.clone(),
        session_start: plugin,
        skill: super::remove_skill(&skill_path()).unwrap_or_else(|e| format!("failed: {e:#}")),
        statusline,
    })
}
