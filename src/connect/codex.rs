//! Codex CLI: the MCP server, a block in its global `AGENTS.md`, hooks in its `hooks.json`, a
//! skill, and the buddy as a status line provider (a second, tiny MCP server Codex reads once a
//! second).

use super::HarnessReport;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const FOOTER: &str = "ui://hippo/footer";
const REVIEW: &str = "$hippo review";
/// The buddy's own MCP server: a status line provider is picked by server and tool.
const STATUSLINE: &str = "hippo-statusline";

/// Codex can add context after a tool call, not before it.
const HOOKS: &[(&str, &str)] = &[
    ("SessionStart", "context --codex"),
    ("PostToolUse", "match --codex"),
    ("UserPromptSubmit", "match --codex"),
];

fn home() -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => dirs::home_dir().unwrap_or_default().join(".codex"),
    }
}

fn hooks_path() -> PathBuf {
    home().join("hooks.json")
}

fn skill_path() -> PathBuf {
    home().join("skills/hippo/SKILL.md")
}

fn load_hooks() -> Result<Value> {
    match std::fs::read_to_string(hooks_path()) {
        Ok(t) if !t.trim().is_empty() => serde_json::from_str(&t)
            .with_context(|| format!("{} is not valid JSON", hooks_path().display())),
        _ => Ok(json!({})),
    }
}

fn save_hooks(v: &Value) -> Result<()> {
    let path = hooks_path();
    if v.as_object().is_some_and(|o| o.is_empty()) {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let text = format!("{}\n", serde_json::to_string_pretty(v)?);
    crate::util::atomic_write(&path, text.as_bytes())
}

pub fn available() -> bool {
    super::command_available("codex")
}

/// Read from the file: no `codex` process.
pub fn connected() -> bool {
    load_hooks().is_ok_and(|h| super::has_hooks(&h, HOOKS))
}

fn codex(args: &[&str]) -> Result<std::process::Output> {
    Command::new("codex")
        .args(args)
        .output()
        .context("could not run `codex`")
}

/// Register `name` as a global MCP server running this binary with `args`.
fn add_server(name: &str, args: &[&str], env: Option<&str>) -> Result<String> {
    let exe = super::exe();
    let want = format!("args: {}", args.join(" "));
    let got = codex(&["mcp", "get", name])?;
    if got.status.success() {
        let text = String::from_utf8_lossy(&got.stdout).into_owned();
        let env_ok = text.contains("env: -") != env.is_some();
        if text.contains(&exe) && text.contains(&want) && env_ok {
            return Ok("already registered".into());
        }
        codex(&["mcp", "remove", name])?; // the binary moved, or the options changed
    }
    let mut cmd = vec!["mcp", "add", name];
    if let Some(env) = env {
        cmd.extend(["--env", env]);
    }
    cmd.extend(["--", &exe]);
    cmd.extend(args);
    let out = codex(&cmd)?;
    if !out.status.success() {
        bail!(
            "`codex mcp add {name}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok("registered (every project)".into())
}

fn remove_server(name: &str) -> String {
    let there = codex(&["mcp", "get", name]).is_ok_and(|o| o.status.success());
    if there && codex(&["mcp", "remove", name]).is_ok_and(|o| o.status.success()) {
        "removed".into()
    } else {
        "was not registered".into()
    }
}

pub fn connect(statusline: bool, pixel: bool) -> Result<HarnessReport> {
    if !available() {
        bail!(
            "Codex CLI (`codex`) not found on PATH\n  → Install Codex, or add the MCP server manually: `hippo mcp`"
        );
    }
    let mcp = add_server("hippo", &["mcp"], None)?;
    let instructions = super::write_instruction_block(
        &home().join("AGENTS.md"),
        "codex",
        &super::instructions("codex"),
        false,
    )?;
    let mut hooks = load_hooks()?;
    let session_start = if super::add_hooks(&mut hooks, HOOKS)? {
        save_hooks(&hooks)?;
        "memory index at session start and after compaction; memories pushed after a tool call or on a prompt that matches their triggers. Codex runs new hooks only once you trust them: open `/hooks` in Codex".to_string()
    } else {
        "already present".into()
    };
    let skill = super::install_skill(&skill_path(), &super::chat_skill("Codex", REVIEW), REVIEW)?;
    let statusline = if statusline {
        let added = add_server(
            STATUSLINE,
            &["statusline", "--codex"],
            pixel.then_some("HIPPO_PIXEL=1"),
        )?;
        format!(
            "{added}; pick it once in Codex: `/statusline` → Choose a status line provider → 🦛 hippo"
        )
    } else {
        "untouched (--no-statusline)".into()
    };
    Ok(HarnessReport {
        mcp,
        instructions,
        session_start,
        skill,
        statusline,
    })
}

pub fn disconnect() -> Result<HarnessReport> {
    let mut hooks = load_hooks()?;
    let session_start = if super::remove_hooks(&mut hooks, HOOKS) {
        save_hooks(&hooks)?;
        "removed".to_string()
    } else {
        "untouched".into()
    };
    Ok(HarnessReport {
        mcp: remove_server("hippo"),
        instructions: super::remove_instruction_block(&home().join("AGENTS.md"), "codex", false)?,
        session_start,
        skill: super::remove_skill(&skill_path())?,
        statusline: remove_server(STATUSLINE),
    })
}

#[derive(Default, Clone, PartialEq)]
struct Style {
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
}

fn named(code: u32) -> &'static str {
    [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ][(code - 30) as usize]
}

/// One line of hippo's ANSI status text as Codex footer elements: text takes a colour, and only a
/// row takes a background, so a cell with both is a row around its text.
fn line_tree(line: &str) -> Value {
    let (mut spans, mut style, mut text) = (vec![], Style::default(), String::new());
    let mut flush = |style: &Style, text: &mut String| {
        if text.is_empty() {
            return;
        }
        let mut props = json!({"preserveWhitespace": true});
        if let Some(fg) = &style.fg {
            props["color"] = json!(fg);
        }
        if style.bold {
            props["weight"] = json!("bold");
        }
        let t = json!({"type": "text", "props": props, "children": [std::mem::take(text)]});
        spans.push(match &style.bg {
            Some(bg) => {
                json!({"type": "row", "props": {"gap": 0, "background": bg}, "children": [t]})
            }
            None => t,
        });
    };
    let mut rest = line;
    while let Some(i) = rest.find("\x1b[") {
        text.push_str(&rest[..i]);
        let Some(end) = rest[i..].find('m') else {
            break;
        };
        let was = style.clone();
        let codes: Vec<u32> = rest[i + 2..i + end]
            .split(';')
            .map(|c| c.parse().unwrap_or(0))
            .collect();
        let mut c = codes.iter();
        let hex = |c: &mut std::slice::Iter<u32>| {
            let mut next = || *c.next().unwrap_or(&0);
            (next() == 2).then(|| format!("#{:02x}{:02x}{:02x}", next(), next(), next()))
        };
        while let Some(code) = c.next() {
            match code {
                0 => style = Style::default(),
                1 => style.bold = true,
                30..=37 => style.fg = Some(named(*code).into()),
                38 => style.fg = hex(&mut c),
                48 => style.bg = hex(&mut c),
                _ => {}
            }
        }
        if style != was {
            flush(&was, &mut text);
        }
        rest = &rest[i + end + 1..];
    }
    text.push_str(rest);
    flush(&style, &mut text);
    json!({"type": "row", "props": {"gap": 0, "wrap": "nowrap"}, "children": spans})
}

/// hippo's status text (one line, or the buddy's three) as a Codex footer.
pub fn ui_tree(ansi: &str) -> Value {
    let lines: Vec<Value> = ansi.lines().map(line_tree).collect();
    json!({"type": "col", "props": {"gap": 0}, "children": lines})
}

fn footer(vault: &Path, pixel: bool) -> Value {
    let now = chrono::Utc::now();
    match crate::statusline::snapshot(vault) {
        Some(s) if pixel => ui_tree(&crate::statusline::buddy(&s, true, now)),
        Some(s) => ui_tree(&crate::statusline::line(&s, true, now)),
        None => json!("🦛 no vault · run `hippo init`"),
    }
}

/// Codex's status line provider protocol: MCP over stdio, one JSON message per line. Codex finds
/// the footer through the tool's `openai/ui` entry point and reads its resource about once a
/// second.
pub fn serve_statusline(vault: &Path, pixel: bool) -> Result<()> {
    let tool = json!({
        "name": "statusline",
        "title": "🦛 hippo",
        "description": "Shows the user's hippo memory buddy in the Codex footer. Nothing to call.",
        "inputSchema": {"type": "object", "properties": {}},
        "_meta": {"openai/ui": {"entrypoints": [{"type": "statusline", "resourceUri": FOOTER}]}},
    });
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(req) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if req.get("id").is_none() {
            continue; // a notification
        }
        let params = &req["params"];
        let result = match req["method"].as_str().unwrap_or_default() {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": {"name": "hippo-statusline", "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": [tool]})),
            "tools/call" => Ok(json!({
                "content": [{"type": "text", "text": "This only draws hippo's buddy in the footer."}],
            })),
            "resources/list" => Ok(json!({
                "resources": [{"name": "footer", "uri": FOOTER, "mimeType": "application/json"}],
            })),
            "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
            "resources/read" if params["uri"] == FOOTER => Ok(json!({
                "contents": [{
                    "uri": FOOTER,
                    "mimeType": "application/json",
                    "text": footer(vault, pixel).to_string(),
                }],
            })),
            other => Err(format!("unknown request: {other}")),
        };
        let mut reply = json!({"jsonrpc": "2.0", "id": req["id"]});
        match result {
            Ok(r) => reply["result"] = r,
            Err(e) => reply["error"] = json!({"code": -32601, "message": e}),
        }
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_becomes_footer_elements() {
        let t =
            line_tree("\x1b[38;2;1;2;3m\x1b[48;2;255;0;16m▀\x1b[0m  \x1b[35mhippo\x1b[0m napping");
        let kids = t["children"].as_array().unwrap();
        assert_eq!(kids[0]["type"], "row");
        assert_eq!(kids[0]["props"]["background"], "#ff0010");
        assert_eq!(kids[0]["children"][0]["props"]["color"], "#010203");
        assert_eq!(kids[1]["children"][0], "  ");
        assert_eq!(kids[2]["props"]["color"], "magenta");
        assert_eq!(kids[3]["children"][0], " napping");
        assert_eq!(ui_tree("a\nb")["children"].as_array().unwrap().len(), 2);
    }
}
