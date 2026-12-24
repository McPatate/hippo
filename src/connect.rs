//! Wire hippo into an agent harness (and back out).
//!
//! Every harness gets the same things, each in the harness's own way: the MCP server, the memory
//! instructions, the index at session start, memories pushed when a tool call or prompt matches,
//! the review skill, and the pixel buddy, redrawn every second where the harness can redraw on a
//! timer (agy 1.5.26 only redraws when the agent's state changes). A new connector isn't done
//! without them.
//!
//! Claude Code is here; the pi, agy, OpenCode and Codex connectors live in submodules and reuse the
//! same instructions and skill. Everything is reversible with `hippo disconnect <harness>`.

pub mod agy;
pub mod codex;
pub mod opencode;
pub mod pi;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn start_marker(harness: &str) -> String {
    format!(
        "<!-- hippo:start (managed by `hippo connect {harness}`; `hippo disconnect {harness}` removes it) -->"
    )
}
const END: &str = "<!-- hippo:end -->";
/// The managed instructions: the same for every harness, but for what only one of them has.
pub(crate) fn instructions(harness: &str) -> String {
    let (auto_memory, review) = match harness {
        "claude" => (
            "- Your own auto memory is collected into hippo at each session start (as drafts the user reviews), so other agents and machines get it too.\n",
            "/hippo review",
        ),
        "agy" | "opencode" => ("", "/hippo review"),
        "codex" => ("", "$hippo review"),
        _ => ("", "/skill:hippo review"),
    };
    format!(
        "# Memory

Use the **hippo** MCP server as long-term memory (the user's own encrypted, portable vault):
- Each session starts with an index of the memories for this project: `recall` what is relevant to the task, `search_memories` for anything else.
- Save durable facts, preferences and feedback with `remember` (one topic per memory, short kebab-case names; update instead of duplicating).
- Work in flight the next session should pick up (state, next steps): `handoff` with a short topic; it replaces the last handoff on that topic. Don't `remember` work state, and no dates in names.
- Write what stays true. Avoid facts that expire by nature ('on Tuesday we did X', 'the PR is in review'): when time matters, give an absolute date.
{auto_memory}- Memories are general guidance from past sessions and can be outdated; what the user says now wins. Your writes are drafts until the user approves them (`{review}`, or `hippo review` in a terminal).
- Never store secrets in memory.
- After saving, updating or forgetting a memory, mention it in one short line (e.g. `🦛 remembered prefers-rust`)."
    )
}
/// What an early hippo version wrote to CLAUDE.md without markers.
const LEGACY_PREFIX: &str = "# Memory\n\nUse the **hippo** MCP server as long-term memory";

fn claude_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    dirs::home_dir().unwrap_or_default().join(".claude")
}

pub fn claude_available() -> bool {
    command_available("claude")
}

pub(crate) fn command_available(command: &str) -> bool {
    Command::new(command)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

pub(crate) fn exe() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hippo".into())
}

pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[derive(Debug, Default, serde::Serialize)]
pub struct HarnessReport {
    pub mcp: String,
    pub instructions: String,
    pub session_start: String,
    pub skill: String,
    /// Empty for a harness whose status line hippo doesn't set this way.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub statusline: String,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub mcp: String,
    pub instructions: String,
    pub statusline: String,
    pub file_access: String,
    pub session_start: String,
    pub skill: String,
}

/// Is hippo registered as a user-scope MCP server?
pub fn mcp_connected() -> bool {
    Command::new("claude")
        .args(["mcp", "get", "hippo"])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("User"))
}

fn connect_mcp() -> Result<String> {
    if mcp_connected() {
        let get = Command::new("claude")
            .args(["mcp", "get", "hippo"])
            .output()?;
        if String::from_utf8_lossy(&get.stdout).contains(&exe()) {
            return Ok("already connected (user scope)".into());
        }
        // The hippo binary moved (e.g. cargo → prebuilt): re-register at the new path.
        Command::new("claude")
            .args(["mcp", "remove", "-s", "user", "hippo"])
            .output()?;
    }
    let out = Command::new("claude")
        .args(["mcp", "add", "-s", "user", "hippo", "--", &exe(), "mcp"])
        .output()
        .context("could not run `claude`")?;
    if !out.status.success() {
        bail!(
            "`claude mcp add` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok("added (user scope: every project)".into())
}

fn disconnect_mcp() -> String {
    let mut removed = vec![];
    for scope in ["user", "local"] {
        let ok = Command::new("claude")
            .args(["mcp", "remove", "-s", scope, "hippo"])
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            removed.push(scope);
        }
    }
    if removed.is_empty() {
        "was not registered".into()
    } else {
        format!("removed ({} scope)", removed.join(" + "))
    }
}

fn write_instructions() -> Result<String> {
    write_instruction_block(
        &claude_dir().join("CLAUDE.md"),
        "claude",
        &instructions("claude"),
        true,
    )
}

pub(crate) fn write_instruction_block(
    path: &Path,
    harness: &str,
    instructions: &str,
    migrate_legacy: bool,
) -> Result<String> {
    let current = std::fs::read_to_string(path).unwrap_or_default();
    let start = start_marker(harness);
    let block = format!("{start}\n{instructions}\n{END}");
    let (next, what) = if let (Some(s), Some(e)) = (current.find(&start), current.find(END)) {
        let next = format!("{}{block}{}", &current[..s], &current[e + END.len()..]);
        (
            next,
            if current[s..e + END.len()] == block {
                "already present"
            } else {
                "updated"
            },
        )
    } else if migrate_legacy && current.starts_with(LEGACY_PREFIX) {
        // Replace the unmarked block an earlier version wrote (it was the whole file).
        (format!("{block}\n"), "migrated to a managed block")
    } else if current.trim().is_empty() {
        (format!("{block}\n"), "added")
    } else {
        (format!("{}\n\n{block}\n", current.trim_end()), "added")
    };
    if next != current {
        crate::util::atomic_write(path, next.as_bytes())?;
    }
    Ok(format!("{what} in {}", crate::util::pretty_path(path)))
}

fn remove_instructions() -> Result<String> {
    remove_instruction_block(&claude_dir().join("CLAUDE.md"), "claude", true)
}

pub(crate) fn remove_instruction_block(
    path: &Path,
    harness: &str,
    remove_legacy: bool,
) -> Result<String> {
    let current = std::fs::read_to_string(path).unwrap_or_default();
    let start = start_marker(harness);
    let next = if let (Some(s), Some(e)) = (current.find(&start), current.find(END)) {
        format!("{}{}", current[..s].trim_end(), &current[e + END.len()..])
            .trim()
            .to_string()
    } else if remove_legacy && current.starts_with(LEGACY_PREFIX) {
        String::new()
    } else {
        return Ok("not present".into());
    };
    if next.is_empty() {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    } else {
        crate::util::atomic_write(path, format!("{next}\n").as_bytes())?;
    }
    Ok(format!("removed from {}", crate::util::pretty_path(path)))
}

fn settings_path() -> PathBuf {
    claude_dir().join("settings.json")
}

fn load_settings() -> Result<Value> {
    let p = settings_path();
    if !p.exists() {
        return Ok(json!({}));
    }
    let text = std::fs::read_to_string(&p)?;
    serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid JSON — not touching it", p.display()))
}

fn save_settings(v: &Value) -> Result<()> {
    let p = settings_path();
    let backup = claude_dir().join("settings.json.hippo-backup");
    if p.exists() && !backup.exists() {
        std::fs::copy(&p, &backup)?; // one-time safety copy of the original
    }
    crate::util::atomic_write(
        &p,
        format!("{}\n", serde_json::to_string_pretty(v)?).as_bytes(),
    )
}

/// `SessionStart` runs on startup, resume, `/clear` and after a compaction: each time, hippo
/// collects what Claude's auto memory wrote, then gives the agent the memory index for its folder.
/// Before each tool call and on each prompt, `hippo match` pushes the memories whose triggers match.
const HOOKS: &[(&str, &str)] = &[
    ("SessionStart", "context --claude"),
    ("PreToolUse", "match --claude"),
    ("UserPromptSubmit", "match --claude"),
];

fn is_our_hook(h: &Value, ours: &[(&str, &str)]) -> bool {
    let ours = |c: &str| c.contains("hippo") && ours.iter().any(|(_, args)| c.ends_with(args));
    h["hooks"]
        .as_array()
        .is_some_and(|hs| hs.iter().any(|c| c["command"].as_str().is_some_and(ours)))
}

/// Does a settings object (Claude Code's `settings.json`, Codex's `hooks.json`) run `ours`?
pub(crate) fn has_hooks(settings: &Value, ours: &[(&str, &str)]) -> bool {
    settings["hooks"]["SessionStart"]
        .as_array()
        .is_some_and(|l| l.iter().any(|h| is_our_hook(h, ours)))
}

/// Are hippo's hooks in Claude Code's settings? Read from the file: no `claude` process.
pub fn claude_connected() -> bool {
    load_settings().is_ok_and(|s| has_hooks(&s, HOOKS))
}

/// Add `ours` (event, hippo arguments) to a settings object, replacing an older binary's.
/// False when they were all there already.
pub(crate) fn add_hooks(settings: &mut Value, ours: &[(&str, &str)]) -> Result<bool> {
    let obj = settings
        .as_object_mut()
        .context("the settings are not a JSON object")?;
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("hooks is not an object")?;
    let mut changed = false;
    for (event, args) in ours {
        let list = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .with_context(|| format!("hooks.{event} is not a list"))?;
        let mut hook =
            json!({"type": "command", "command": format!("{} {args}", sh_quote(&exe()))});
        if *event != "SessionStart" {
            hook["timeout"] = json!(5);
        }
        let group = json!({"hooks": [hook]});
        if !list.contains(&group) {
            list.retain(|h| !is_our_hook(h, ours)); // an older binary path
            list.push(group);
            changed = true;
        }
    }
    Ok(changed)
}

/// Take `ours` out of a settings object. False when none was there.
pub(crate) fn remove_hooks(settings: &mut Value, ours: &[(&str, &str)]) -> bool {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    for (event, _) in ours {
        let Some(list) = hooks.get_mut(*event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = list.len();
        list.retain(|h| !is_our_hook(h, ours));
        changed |= list.len() != before;
        if list.is_empty() {
            hooks.remove(*event);
        }
    }
    if hooks.is_empty() {
        settings.as_object_mut().unwrap().remove("hooks");
    }
    changed
}

fn connect_hooks() -> Result<String> {
    let mut settings = load_settings()?;
    if !add_hooks(&mut settings, HOOKS)? {
        return Ok("already present".into());
    }
    save_settings(&settings)?;
    Ok("memory index at session start and after compaction; memories pushed when a tool call or prompt matches their triggers".into())
}

fn disconnect_hooks() -> Result<String> {
    let mut settings = load_settings()?;
    if !remove_hooks(&mut settings, HOOKS) {
        return Ok("untouched".into());
    }
    save_settings(&settings)?;
    Ok("removed".into())
}

pub(crate) const SKILL: &str = include_str!("skill.md");

const CHAT_SKILL: &str = include_str!("connect/chat-skill.md");

/// Claude Code's skill for a harness without its question tool: the survey is the same, the user
/// decides in the chat.
pub(crate) fn chat_skill(harness: &str, invocation: &str) -> String {
    let (start, end) = (
        SKILL.find("### 1. ").expect("survey heading"),
        SKILL.find("### 2. ").expect("decide heading"),
    );
    // agy and OpenCode say they can show dialogs; pi has none.
    let dialog = match harness {
        "pi" => "pi can't show hippo's own dialog, so nothing you propose is applied here: it is \
                 saved as drafts, and the user approves them with `hippo review` in a terminal."
            .to_string(),
        _ => format!(
            "If {harness} shows hippo's own dialog when you propose changes, the user confirms \
             there. If it doesn't, what you propose is saved as drafts, and the user approves \
             them with `hippo review` in a terminal."
        ),
    };
    CHAT_SKILL
        .replace("{{survey}}", &SKILL[start..end])
        .replace("{{dialog}}", &dialog)
        .replace("{{harness}}", harness)
        .replace("{{invocation}}", invocation)
}

fn skill_path() -> PathBuf {
    claude_dir().join("skills/hippo/SKILL.md")
}

/// A SKILL.md some hippo version wrote (not the user's own `hippo` skill).
fn is_our_skill(text: &str) -> bool {
    text.lines().any(|l| l == "name: hippo") && text.lines().any(|l| l == "argument-hint: review")
}

/// Install a hippo user skill, never over someone else's.
fn connect_skill() -> Result<String> {
    install_skill(&skill_path(), SKILL, "/hippo review")
}

pub(crate) fn install_skill(path: &Path, skill: &str, invocation: &str) -> Result<String> {
    let what = match std::fs::read_to_string(path) {
        Ok(t) if t == skill => return Ok("already set".into()),
        Ok(t) if is_our_skill(&t) => "updated",
        _ if path.parent().is_some_and(|d| d.exists()) => {
            return Ok(format!(
                "skipped: {} exists and isn't hippo's",
                crate::util::pretty_path(path)
            ));
        }
        _ => "added",
    };
    std::fs::create_dir_all(path.parent().unwrap())?;
    crate::util::atomic_write(path, skill.as_bytes())?;
    Ok(format!("{what}: {invocation}"))
}

fn disconnect_skill() -> Result<String> {
    remove_skill(&skill_path())
}

pub(crate) fn remove_skill(path: &Path) -> Result<String> {
    if !std::fs::read_to_string(path).is_ok_and(|t| is_our_skill(&t)) {
        return Ok("untouched".into());
    }
    std::fs::remove_file(path)?;
    let _ = std::fs::remove_dir(path.parent().unwrap()); // only if now empty
    Ok("removed".into())
}

/// Install a generated extension/plugin, leaving a same-named user file alone.
pub(crate) fn install_managed(path: &Path, text: &str, harness: &str) -> Result<String> {
    let managed = format!("Managed by `hippo connect {harness}`");
    let what = match std::fs::read_to_string(path) {
        Ok(t) if t == text => return Ok("already set".into()),
        Ok(t) if t.contains(&managed) => "updated",
        Ok(_) => {
            return Ok(format!(
                "skipped: {} exists and isn't hippo's",
                crate::util::pretty_path(path)
            ));
        }
        Err(_) => "added",
    };
    crate::util::atomic_write(path, text.as_bytes())?;
    Ok(what.into())
}

pub(crate) fn remove_managed(path: &Path, harness: &str) -> Result<String> {
    let managed = format!("Managed by `hippo connect {harness}`");
    if !std::fs::read_to_string(path).is_ok_and(|t| t.contains(&managed)) {
        return Ok("untouched".into());
    }
    std::fs::remove_file(path)?;
    Ok("removed".into())
}

/// `hippo statusline`, after the user's own status line command if they had one.
pub(crate) fn statusline_command(pixel: bool, wrapped: Option<&str>) -> String {
    let mut cmd = format!("{} statusline", exe());
    if pixel {
        cmd = format!("HIPPO_PIXEL=1 {cmd}");
    }
    if let Some(w) = wrapped {
        cmd += &format!(" --wrap {}", sh_quote(w));
    }
    cmd
}

pub(crate) fn is_ours(cmd: &str) -> bool {
    cmd.contains("hippo statusline") || cmd.contains(&format!("{} statusline", exe()))
}

fn connect_statusline(pixel: bool) -> Result<String> {
    let mut settings = load_settings()?;
    let obj = settings
        .as_object_mut()
        .context("settings.json is not a JSON object")?;
    let existing = obj.get("statusLine").cloned();
    let prior_cmd = existing
        .as_ref()
        .and_then(|s| s["command"].as_str())
        .map(str::to_string);
    // Remember someone else's status line so disconnect can restore it exactly.
    let mut gc = crate::config::GlobalConfig::load()?;
    let wrapped = match &prior_cmd {
        Some(c) if is_ours(c) => gc
            .claude_statusline_backup
            .as_ref()
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
            .and_then(|v| v["command"].as_str().map(str::to_string)),
        Some(c) => {
            gc.claude_statusline_backup = Some(serde_json::to_string(existing.as_ref().unwrap())?);
            gc.save()?;
            Some(c.clone())
        }
        None => None,
    };
    let cmd = statusline_command(pixel, wrapped.as_deref());
    let mut line =
        json!({"type": "command", "command": cmd, "refreshInterval": if pixel { 1 } else { 2 }});
    if let Some(p) = existing.as_ref().and_then(|e| e.get("padding")) {
        line["padding"] = p.clone();
    }
    obj.insert("statusLine".into(), line);
    save_settings(&settings)?;
    let buddy = if pixel {
        "set, with your hippo buddy (`--no-pixel` for one plain line)"
    } else {
        "set"
    };
    Ok(match wrapped {
        Some(_) => format!("{buddy}, wrapping your existing status line"),
        None => buddy.into(),
    })
}

fn disconnect_statusline() -> Result<String> {
    let mut settings = load_settings()?;
    let Some(obj) = settings.as_object_mut() else {
        return Ok("untouched".into());
    };
    let ours = obj
        .get("statusLine")
        .and_then(|s| s["command"].as_str())
        .is_some_and(is_ours);
    if !ours {
        return Ok("not ours, untouched".into());
    }
    let mut gc = crate::config::GlobalConfig::load()?;
    let what = match gc.claude_statusline_backup.take() {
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

/// Paths Claude's own tools must not touch: hippo home (key, config) and the vault if elsewhere.
fn guarded_paths() -> Vec<String> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs = vec![crate::config::hippo_home()];
    if let Some(v) = crate::config::GlobalConfig::load()
        .ok()
        .and_then(|g| g.default_vault)
    {
        if !v.starts_with(&dirs[0]) {
            dirs.push(v);
        }
    }
    dirs.iter()
        .map(|d| match d.strip_prefix(&home) {
            Ok(rel) => format!("~/{}", rel.display()),
            Err(_) => format!("/{}", d.display()), // `//abs` in Claude Code rule syntax
        })
        .collect()
}

fn deny_rules() -> Vec<String> {
    guarded_paths()
        .iter()
        .flat_map(|p| {
            [
                format!("Read({p})"),
                format!("Read({p}/**)"),
                format!("Edit({p})"),
                format!("Edit({p}/**)"),
            ]
        })
        .collect()
}

/// Deny Claude's file tools (and the Bash file commands it recognises) access to hippo's files,
/// so MCP is the only door. Records what it added so disconnect removes exactly that.
fn connect_file_access() -> Result<String> {
    let mut settings = load_settings()?;
    let obj = settings
        .as_object_mut()
        .context("settings.json is not a JSON object")?;
    let deny = obj
        .entry("permissions")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("permissions is not an object")?
        .entry("deny")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("permissions.deny is not a list")?;
    let mut gc = crate::config::GlobalConfig::load()?;
    for rule in deny_rules() {
        if !deny.iter().any(|r| r.as_str() == Some(&rule)) {
            deny.push(json!(rule));
            gc.claude_deny_added.push(rule);
        }
    }
    // OS-level too, once the user enables Claude Code's sandbox (`/sandbox`).
    let deny_read = obj
        .entry("sandbox")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("sandbox is not an object")?
        .entry("filesystem")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("sandbox.filesystem is not an object")?
        .entry("denyRead")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("sandbox.filesystem.denyRead is not a list")?;
    for p in guarded_paths() {
        let p = p
            .strip_prefix('/')
            .filter(|q| q.starts_with('/'))
            .map(str::to_string)
            .unwrap_or(p); // `//abs` is rule syntax only
        if !deny_read.iter().any(|r| r.as_str() == Some(&p)) {
            deny_read.push(json!(p));
            gc.claude_sandbox_added.push(p);
        }
    }
    save_settings(&settings)?;
    gc.save()?;
    Ok(
        "Claude's file tools denied on hippo's files (enable `/sandbox` to also stop scripts)"
            .into(),
    )
}

fn disconnect_file_access() -> Result<String> {
    let mut gc = crate::config::GlobalConfig::load()?;
    if gc.claude_deny_added.is_empty() && gc.claude_sandbox_added.is_empty() {
        return Ok("untouched".into());
    }
    let mut settings = load_settings()?;
    if let Some(perms) = settings
        .get_mut("permissions")
        .and_then(Value::as_object_mut)
    {
        if let Some(deny) = perms.get_mut("deny").and_then(Value::as_array_mut) {
            deny.retain(|r| {
                !r.as_str()
                    .is_some_and(|r| gc.claude_deny_added.iter().any(|a| a == r))
            });
            if deny.is_empty() {
                perms.remove("deny");
            }
        }
        if perms.is_empty() {
            settings.as_object_mut().unwrap().remove("permissions");
        }
    }
    let ours = &gc.claude_sandbox_added;
    if let Some(sb) = settings.get_mut("sandbox").and_then(Value::as_object_mut) {
        if let Some(fs) = sb.get_mut("filesystem").and_then(Value::as_object_mut) {
            if let Some(dr) = fs.get_mut("denyRead").and_then(Value::as_array_mut) {
                dr.retain(|r| !r.as_str().is_some_and(|r| ours.iter().any(|a| a == r)));
                if dr.is_empty() {
                    fs.remove("denyRead");
                }
            }
            if fs.is_empty() {
                sb.remove("filesystem");
            }
        }
        if sb.is_empty() {
            settings.as_object_mut().unwrap().remove("sandbox");
        }
    }
    save_settings(&settings)?;
    gc.claude_deny_added.clear();
    gc.claude_sandbox_added.clear();
    gc.save()?;
    Ok("deny rules removed".into())
}

pub fn connect_claude(statusline: bool, pixel: bool) -> Result<Report> {
    if !claude_available() {
        bail!(
            "Claude Code CLI (`claude`) not found on PATH\n  → Install Claude Code, or add the MCP server manually: `hippo mcp`"
        );
    }
    Ok(Report {
        mcp: connect_mcp()?,
        instructions: write_instructions()?,
        statusline: if statusline {
            connect_statusline(pixel)?
        } else {
            "skipped".into()
        },
        file_access: connect_file_access()?,
        session_start: connect_hooks()?,
        skill: connect_skill().unwrap_or_else(|e| format!("failed: {e:#}")),
    })
}

pub fn disconnect_claude() -> Result<Report> {
    Ok(Report {
        mcp: if claude_available() {
            disconnect_mcp()
        } else {
            "claude CLI not found".into()
        },
        instructions: remove_instructions()?,
        statusline: disconnect_statusline()?,
        file_access: disconnect_file_access()?,
        session_start: disconnect_hooks()?,
        skill: disconnect_skill().unwrap_or_else(|e| format!("failed: {e:#}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(sh_quote("echo 'hi' there"), r"'echo '\''hi'\'' there'");
    }
}
