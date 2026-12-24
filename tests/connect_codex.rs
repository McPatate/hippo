//! `hippo connect codex` / `disconnect codex` against a sandboxed Codex home and a fake `codex`
//! CLI. One test per binary: it mutates process env.

use serde_json::Value;
use std::path::Path;

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

#[test]
fn connect_and_disconnect_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("codex-home");
    std::fs::create_dir_all(&home).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let servers = tmp.path().join("servers");
    std::fs::create_dir_all(&servers).unwrap();
    // Fake `codex`: keeps one file per MCP server, printed by `mcp get` like the real one.
    let script = format!(
        r#"#!/bin/sh
d={servers}
case "$1 $2" in
  "mcp add")
    name=$3; shift 3; env=-
    [ "$1" = "--env" ] && env=$2 && shift 2
    shift; cmd=$1; shift
    printf '  command: %s\n  args: %s\n  env: %s\n' "$cmd" "$*" "$env" > "$d/$name";;
  "mcp remove") rm -f "$d/$3";;
  "mcp get") [ -f "$d/$3" ] && cat "$d/$3" && exit 0; exit 1;;
esac
exit 0
"#,
        servers = servers.display()
    );
    std::fs::write(bin.join("codex"), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let their_hooks = r#"{
  "hooks": {
    "SubagentStart": [
      {
        "matcher": "theirs",
        "hooks": [
          {
            "type": "command",
            "command": "sh theirs.sh"
          }
        ]
      }
    ]
  }
}
"#;
    std::fs::write(home.join("hooks.json"), their_hooks).unwrap();
    std::fs::write(home.join("AGENTS.md"), "# Mine\n\nKeep this.\n").unwrap();
    let their_config =
        "# my model\nmodel = \"gpt\"\n\n[tui]\ntheme = \"dark\"\n\n[notice]\nseen = true\n";
    std::fs::write(home.join("config.toml"), their_config).unwrap();
    let provider =
        "status_line_provider = { server = \"hippo-statusline\", tool = \"statusline\" }\n";
    // SAFETY: single-threaded test binary.
    unsafe {
        std::env::set_var("CODEX_HOME", &home);
        std::env::set_var("HIPPO_HOME", tmp.path().join("hippo-home"));
        std::env::set_var(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }
    use hippo::connect::codex;

    assert!(!codex::connected());
    let r = codex::connect(true, true).unwrap();
    assert!(r.mcp.starts_with("registered"), "{}", r.mcp);
    assert!(r.session_start.contains("/hooks"), "{}", r.session_start);
    assert!(
        r.statusline.contains("selected as the status line"),
        "{}",
        r.statusline
    );
    assert!(codex::connected());
    assert_eq!(
        read(&home.join("config.toml")),
        format!(
            "# my model\nmodel = \"gpt\"\n\n[tui]\n{provider}theme = \"dark\"\n\n[notice]\nseen = true\n"
        )
    );

    assert!(read(&servers.join("hippo")).contains("args: mcp\n"));
    let line = read(&servers.join("hippo-statusline"));
    assert!(line.contains("args: statusline --codex") && line.contains("env: HIPPO_PIXEL=1"));

    let hooks: Value = serde_json::from_str(&read(&home.join("hooks.json"))).unwrap();
    assert_eq!(hooks["hooks"]["SubagentStart"][0]["matcher"], "theirs");
    let command = |event: &str| {
        hooks["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert!(command("SessionStart").ends_with("context --codex"));
    assert!(command("PostToolUse").ends_with("match --codex"));
    assert!(command("UserPromptSubmit").ends_with("match --codex"));
    assert!(
        hooks["hooks"]["PreToolUse"].is_null(),
        "Codex adds no context before a tool"
    );

    let agents = read(&home.join("AGENTS.md"));
    assert!(agents.starts_with("# Mine\n\nKeep this.\n"));
    assert!(agents.contains("**hippo** MCP server") && agents.contains("`$hippo review`"));
    let skill = read(&home.join("skills/hippo/SKILL.md"));
    assert!(skill.starts_with("---\nname: hippo\n") && skill.contains("$hippo review"));

    // Again: nothing changes.
    let before = (read(&home.join("hooks.json")), agents.clone());
    let r = codex::connect(true, true).unwrap();
    assert_eq!(r.mcp, "already registered");
    assert_eq!(r.session_start, "already present");
    assert_eq!(r.skill, "already set");
    assert!(
        r.statusline
            .starts_with("already registered, already selected")
    );
    assert_eq!(
        before,
        (
            read(&home.join("hooks.json")),
            read(&home.join("AGENTS.md"))
        )
    );

    // A plain line instead of the buddy: the provider is registered again without its setting.
    codex::connect(true, false).unwrap();
    assert!(read(&servers.join("hippo-statusline")).contains("env: -"));

    codex::disconnect().unwrap();
    assert!(!codex::connected());
    assert_eq!(read(&home.join("hooks.json")), their_hooks);
    assert_eq!(read(&home.join("AGENTS.md")), "# Mine\n\nKeep this.\n");
    assert!(!home.join("skills/hippo").exists());
    assert_eq!(std::fs::read_dir(&servers).unwrap().count(), 0);
    assert_eq!(read(&home.join("config.toml")), their_config);

    // No `[tui]` table yet: one is added, and taken away again.
    let bare = "model = \"gpt\"\n";
    std::fs::write(home.join("config.toml"), bare).unwrap();
    codex::connect(true, true).unwrap();
    assert_eq!(
        read(&home.join("config.toml")),
        format!("{bare}\n[tui]\n{provider}")
    );
    codex::disconnect().unwrap();
    assert_eq!(read(&home.join("config.toml")), bare);

    // Somebody else's provider stays.
    let theirs = "[tui]\nstatus_line_provider = { server = \"mine\", tool = \"footer\" }\n";
    std::fs::write(home.join("config.toml"), theirs).unwrap();
    let r = codex::connect(true, true).unwrap();
    assert!(
        r.statusline.contains("pick it in Codex"),
        "{}",
        r.statusline
    );
    codex::disconnect().unwrap();
    assert_eq!(read(&home.join("config.toml")), theirs);
}
