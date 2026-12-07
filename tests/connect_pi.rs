//! `hippo connect pi` / `disconnect pi` in a sandbox. One test: it mutates process env.

use std::ops::Not;
use std::path::Path;

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn connect_and_disconnect_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let pi = tmp.path().join("pi-agent");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("pi"), "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let original_mcp = r#"{
  "mcpServers": {
    "hippo": {"command": "/my/old-hippo", "args": ["mcp"], "timeout": 9},
    "other": {"command": "other-server"}
  }
}"#;
    std::fs::create_dir_all(&pi).unwrap();
    std::fs::write(pi.join("mcp.json"), original_mcp).unwrap();
    std::fs::write(pi.join("AGENTS.md"), "# Mine\n\nKeep this.\n").unwrap();
    // SAFETY: single-threaded test binary.
    unsafe {
        std::env::set_var("PI_CODING_AGENT_DIR", &pi);
        std::env::set_var("HIPPO_HOME", tmp.path().join("hippo-home"));
        std::env::set_var(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }

    let r = hippo::connect::pi::connect(true).unwrap();
    assert!(r.mcp.starts_with("updated"), "{}", r.mcp);
    let config: serde_json::Value = serde_json::from_str(&read(&pi.join("mcp.json"))).unwrap();
    assert_eq!(config["mcpServers"]["other"]["command"], "other-server");
    assert_eq!(config["mcpServers"]["hippo"]["args"][0], "mcp");
    assert_eq!(config["mcpServers"]["hippo"]["exposure"], "direct");
    assert!(read(&pi.join("AGENTS.md")).starts_with("# Mine\n\nKeep this.\n"));
    let extension = pi.join("extensions/hippo.ts");
    assert!(read(&extension).contains("session_compact"));
    assert!(
        !read(&extension).contains("__HIPPO_"),
        "every placeholder is filled"
    );
    assert!(
        pi.join("mcp.json.hippo-backup").exists().not(),
        "nothing is left behind"
    );
    let skill = read(&pi.join("skills/hippo/SKILL.md"));
    assert!(
        skill.contains("### 1. Survey first") && skill.contains("`hippo review` in a terminal"),
        "{skill}"
    );
    assert!(
        !skill.contains("{{")
            && !skill.contains("AskUserQuestion")
            && !skill.contains("$ARGUMENTS"),
        "{skill}"
    );
    assert!(read(&pi.join("AGENTS.md")).contains("/skill:hippo review"));

    assert!(read(&extension).contains("const PIXEL = true;"));
    let r = hippo::connect::pi::connect(true).unwrap();
    assert!(r.mcp.starts_with("already"));
    assert_eq!(
        read(&pi.join("AGENTS.md")).matches("hippo:start").count(),
        1
    );
    assert_eq!(r.session_start, "already set");
    hippo::connect::pi::connect(false).unwrap();
    assert!(
        read(&extension).contains("const PIXEL = false;"),
        "--no-pixel"
    );

    let r = hippo::connect::pi::disconnect().unwrap();
    assert!(r.mcp.contains("restored"), "{}", r.mcp);
    let config: serde_json::Value = serde_json::from_str(&read(&pi.join("mcp.json"))).unwrap();
    let original: serde_json::Value = serde_json::from_str(original_mcp).unwrap();
    assert_eq!(
        config, original,
        "the user's previous MCP entry is restored"
    );
    assert_eq!(read(&pi.join("AGENTS.md")), "# Mine\n\nKeep this.\n");
    assert!(!extension.exists());
    assert!(!pi.join("skills/hippo").exists());

    // Never replace or remove somebody else's resources.
    std::fs::create_dir_all(extension.parent().unwrap()).unwrap();
    std::fs::write(&extension, "// my own extension\n").unwrap();
    std::fs::create_dir_all(pi.join("skills/hippo")).unwrap();
    let skill = pi.join("skills/hippo/SKILL.md");
    std::fs::write(&skill, "---\nname: hippo\ndescription: mine\n---\n").unwrap();
    let r = hippo::connect::pi::connect(true).unwrap();
    assert!(
        r.session_start.starts_with("skipped"),
        "{}",
        r.session_start
    );
    assert!(r.skill.starts_with("skipped"), "{}", r.skill);
    hippo::connect::pi::disconnect().unwrap();
    assert_eq!(read(&extension), "// my own extension\n");
    assert_eq!(read(&skill), "---\nname: hippo\ndescription: mine\n---\n");
}
