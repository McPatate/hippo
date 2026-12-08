//! `hippo connect opencode` / `disconnect opencode` in a sandbox. One test: it mutates process env.

use std::path::Path;

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn connect_and_disconnect_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("opencode"), "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let exec = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(bin.join("opencode"), exec).unwrap();
    }
    // SAFETY: single-threaded test binary.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", tmp.path().join("config"));
        std::env::set_var("HIPPO_HOME", tmp.path().join("hippo-home"));
        std::env::set_var(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }
    let dir = tmp.path().join("config/opencode");
    let (plugin, tui) = (
        dir.join("plugins/hippo/index.ts"),
        dir.join("plugins/hippo/tui.tsx"),
    );
    let skill = dir.join("skills/hippo/SKILL.md");
    assert!(!hippo::connect::opencode::connected());

    let r = hippo::connect::opencode::connect(true, true).unwrap();
    assert!(r.mcp.starts_with("added"), "{}", r.mcp);
    assert_eq!(r.statusline, "added");
    assert!(hippo::connect::opencode::connected());
    let text = read(&plugin);
    assert!(text.contains("ctx.mcp.transform") && text.contains("`/hippo review`"));
    assert!(
        !text.contains("__HIPPO_") && !read(&tui).contains("__HIPPO_"),
        "every placeholder is filled"
    );
    let text = read(&skill);
    assert!(
        text.contains("### 1. Survey first")
            && text.contains("If OpenCode shows hippo's own dialog"),
        "{text}"
    );
    assert!(!text.contains("{{") && !text.contains("AskUserQuestion"));

    assert!(read(&tui).contains("const PIXEL = true"));
    hippo::connect::opencode::connect(true, false).unwrap();
    assert!(read(&tui).contains("const PIXEL = false"), "--no-pixel");
    let r = hippo::connect::opencode::connect(false, true).unwrap();
    assert_eq!(r.mcp, "already set");
    assert_eq!(r.skill, "already set");
    assert!(!tui.exists(), "--no-statusline");
    hippo::connect::opencode::connect(true, true).unwrap();

    let r = hippo::connect::opencode::disconnect().unwrap();
    assert_eq!(r.mcp, "removed");
    assert!(!dir.join("plugins/hippo").exists() && !dir.join("skills/hippo").exists());
    assert!(!hippo::connect::opencode::connected());

    // Never replace or remove somebody else's plugin.
    std::fs::create_dir_all(plugin.parent().unwrap()).unwrap();
    std::fs::write(&plugin, "// my own plugin\n").unwrap();
    let r = hippo::connect::opencode::connect(false, true).unwrap();
    assert!(r.mcp.starts_with("skipped"), "{}", r.mcp);
    hippo::connect::opencode::disconnect().unwrap();
    assert_eq!(read(&plugin), "// my own plugin\n");
}
