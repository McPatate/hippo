//! `hippo connect agy` / `disconnect agy` in a sandbox. One test: it mutates process env.

use std::path::Path;

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn connect_and_disconnect_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("agy"), "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // SAFETY: single-threaded test binary.
    unsafe {
        std::env::set_var("HOME", tmp.path());
        std::env::set_var("HIPPO_HOME", tmp.path().join("hippo-home"));
        std::env::set_var(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }
    let plugins = tmp.path().join(".gemini/config/plugins");
    let plugin = plugins.join("hippo");
    std::fs::create_dir_all(&plugins).unwrap();
    assert!(!hippo::connect::agy::connected());

    let r = hippo::connect::agy::connect().unwrap();
    assert!(r.mcp.starts_with("added"), "{}", r.mcp);
    assert!(hippo::connect::agy::connected());
    let json = |name: &str| -> serde_json::Value {
        serde_json::from_str(&read(&plugin.join(name))).unwrap()
    };
    assert_eq!(
        json("mcp_config.json")["mcpServers"]["hippo"]["args"][0],
        "mcp"
    );
    let hooks = &json("hooks.json")["hippo"];
    let command = |hook: &serde_json::Value| hook["command"].as_str().unwrap().to_string();
    assert!(command(&hooks["SessionStart"][0]).ends_with(" context --agy"));
    assert!(command(&hooks["PreInvocation"][0]).ends_with(" match --agy"));
    assert_eq!(hooks["PreToolUse"][0]["matcher"], "*");
    assert!(command(&hooks["PreToolUse"][0]["hooks"][0]).ends_with(" match --agy"));
    assert!(read(&plugin.join("rules/AGENTS.md")).contains("`/hippo review`"));
    let skill = read(&plugin.join("skills/hippo/SKILL.md"));
    assert!(
        skill.contains("### 1. Survey first") && skill.contains("deciding everything in agy"),
        "{skill}"
    );
    assert!(
        !skill.contains("{{") && !skill.contains("AskUserQuestion") && !skill.contains("pi "),
        "{skill}"
    );

    let r = hippo::connect::agy::connect().unwrap();
    assert_eq!(r.mcp, "already set");
    assert_eq!(r.skill, "already set");

    // A file the user added to the plugin survives; the rest goes.
    std::fs::write(plugin.join("rules/mine.md"), "mine\n").unwrap();
    let r = hippo::connect::agy::disconnect().unwrap();
    assert_eq!(r.mcp, "removed");
    assert!(!plugin.join("plugin.json").exists() && !plugin.join("skills").exists());
    assert_eq!(read(&plugin.join("rules/mine.md")), "mine\n");
    std::fs::remove_dir_all(&plugin).unwrap();
    hippo::connect::agy::connect().unwrap();
    hippo::connect::agy::disconnect().unwrap();
    assert!(!plugin.exists(), "nothing is left behind");

    // Never replace or remove somebody else's plugin.
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(plugin.join("plugin.json"), "{\"name\": \"hippo\"}\n").unwrap();
    assert!(hippo::connect::agy::connect().is_err());
    assert_eq!(
        hippo::connect::agy::disconnect().unwrap().mcp,
        "was not registered"
    );
    assert_eq!(read(&plugin.join("plugin.json")), "{\"name\": \"hippo\"}\n");
}
