//! CLI parsing edge cases.

use std::process::Command;

#[test]
fn bool_env_flags_accept_1() {
    let tmp = tempfile::tempdir().unwrap();
    for (var, args) in [
        ("HIPPO_PIXEL", vec!["statusline"]),
        ("HIPPO_AGENT_MODE", vec!["status"]),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_hippo"))
            .args(&args)
            .env(var, "1")
            .env("HIPPO_HOME", tmp.path())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("invalid value"), "{var}=1 rejected: {err}");
    }
}

#[test]
fn every_subcommand_parses() {
    // clap panics at runtime on conflicting arg definitions; `--help` exercises every one.
    let out = Command::new(env!("CARGO_BIN_EXE_hippo"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&out.stdout).to_string();
    let cmds: Vec<&str> = help
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|c| *c != "help")
        .collect();
    assert!(cmds.len() > 10, "{help}");
    for c in cmds {
        let o = Command::new(env!("CARGO_BIN_EXE_hippo"))
            .args([c, "--help"])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "`hippo {c} --help` failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

#[test]
fn add_sets_visibility_only_for_known_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("v");
    let key = hippo::crypto::Key::generate(&tmp.path().join("key.txt")).unwrap();
    let v = hippo::vault::Vault::init(&vault, &key).unwrap();
    v.update_registry("projects: link", |r| {
        r.learn("st", &hippo::project::Ident::of(tmp.path()))
    })
    .unwrap();
    let add = |vis: &str| {
        Command::new(env!("CARGO_BIN_EXE_hippo"))
            .current_dir(tmp.path())
            .env("HIPPO_HOME", tmp.path())
            .args(["--human", "--vault"])
            .arg(&vault)
            .args([
                "add",
                "signoff",
                "-m",
                "Commit with -s.",
                "--visibility",
                vis,
            ])
            .output()
            .unwrap()
    };
    assert!(add("project:st").status.success());
    assert_eq!(
        v.read_memory("signoff")
            .unwrap()
            .extra
            .get("visibility")
            .map(String::as_str),
        Some("project:st")
    );
    let out = add("project:nope");
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("no project `nope`")
    );
    assert!(add("all").status.success());
    assert!(
        !v.read_memory("signoff")
            .unwrap()
            .extra
            .contains_key("visibility")
    );
}

#[test]
fn session_start_index_ends_with_a_review_nudge() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let key = hippo::crypto::Key::generate(&tmp.path().join("key.txt")).unwrap();
    let v = hippo::vault::Vault::init(&tmp.path().join("v"), &key).unwrap();
    let mem = |name: &str| hippo::memory::Memory {
        name: name.into(),
        kind: "feedback".into(),
        body: format!("About {name}."),
        ..Default::default()
    };
    v.remember(&mem("pr-style")).unwrap();
    let context = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hippo"))
            .env("HIPPO_HOME", tmp.path())
            .env("CLAUDE_CONFIG_DIR", tmp.path().join("claude"))
            .arg("--vault")
            .arg(&v.root)
            .arg("context")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            child.stdin.take().unwrap(),
            "{}",
            serde_json::json!({"cwd": tmp.path()})
        )
        .unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    assert!(!context().contains("/hippo review"));
    v.remember_by(&mem("atomic-prs"), Some("claude-code"))
        .unwrap();
    v.remember_by(&mem("tabs"), Some("claude-code")).unwrap();
    let out = context();
    assert!(out.starts_with("🦛 hippo: 3 memories"), "{out}");
    assert!(
        out.lines()
            .last()
            .unwrap()
            .starts_with("🦛 2 change(s) to the memory wait for the user's decision"),
        "{out}"
    );
    let log = std::fs::read_to_string(v.root.join(".hippo/log.jsonl")).unwrap();
    assert!(
        log.lines().last().unwrap().contains("\"pending\":2"),
        "{log}"
    );
}

#[test]
fn repo_roots_are_cached_and_checked_against_the_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let key = hippo::crypto::Key::generate(&tmp.path().join("key.txt")).unwrap();
    let v = hippo::vault::Vault::init(&tmp.path().join("v"), &key).unwrap();
    let repo = tmp.path().canonicalize().unwrap().join("repo");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let clone = |msg: &str| {
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            msg,
        ]);
        git(&["rev-parse", "HEAD"])
    };
    let cache = tmp.path().join("roots.json");
    let project = || {
        let out = Command::new(env!("CARGO_BIN_EXE_hippo"))
            .current_dir(&repo)
            .env("HIPPO_HOME", tmp.path())
            .arg("--vault")
            .arg(&v.root)
            .arg("project")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let roots: std::collections::BTreeMap<String, Vec<String>> =
            serde_json::from_slice(&std::fs::read(&cache).unwrap()).unwrap();
        (
            roots,
            std::fs::metadata(&cache).unwrap().modified().unwrap(),
        )
    };
    let first = clone("first");
    let (roots, written) = project();
    assert_eq!(roots.values().collect::<Vec<_>>(), [&vec![first.clone()]]);
    assert_eq!(project(), (roots, written), "a hit writes nothing");
    let other = clone("another repo at the same path");
    assert_ne!(other, first);
    assert_eq!(project().0.values().collect::<Vec<_>>(), [&vec![other]]);
}

#[test]
fn a_matching_tool_call_gets_the_memory_once_per_session() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let key = hippo::crypto::Key::generate(&tmp.path().join("key.txt")).unwrap();
    let v = hippo::vault::Vault::init(&tmp.path().join("v"), &key).unwrap();
    let mem = |name: &str, triggers: &str| hippo::memory::Memory {
        name: name.into(),
        kind: "reference".into(),
        description: format!("about {name}"),
        body: format!("Rules for {name}."),
        extra: [("triggers".to_string(), triggers.to_string())].into(),
        ..Default::default()
    };
    v.remember(&mem("laptop-access", "pop-os|aq_spark"))
        .unwrap();
    v.remember_by(&mem("unreviewed", "pop-os"), Some("claude-code"))
        .unwrap();
    let run = |args: &[&str], input: serde_json::Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hippo"))
            .env("HIPPO_HOME", tmp.path())
            .env("CLAUDE_CONFIG_DIR", tmp.path().join("claude"))
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("AI_AGENT")
            .arg("--vault")
            .arg(&v.root)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        write!(child.stdin.take().unwrap(), "{input}").unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let ssh = |session: &str| serde_json::json!({"cwd": tmp.path(), "session_id": session, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ssh pop-os uptime"}});
    let out: serde_json::Value =
        serde_json::from_str(&run(&["match", "--claude"], ssh("aaaaaaaa-1"))).unwrap();
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    let text = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        text.contains("`laptop-access` applies here (matched `pop-os`)")
            && text.ends_with("Rules for laptop-access."),
        "{text}"
    );
    assert!(
        !text.contains("unreviewed"),
        "drafts wait for the user: {text}"
    );

    assert_eq!(
        run(&["match", "--claude"], ssh("aaaaaaaa-1")),
        "",
        "once per session"
    );
    assert!(
        run(&["match"], ssh("bbbbbbbb-2")).starts_with("🦛 hippo: your memory `laptop-access`")
    );
    let quiet = serde_json::json!({"cwd": tmp.path(), "session_id": "bbbbbbbb-2", "tool_name": "Bash", "tool_input": {"command": "ls"}});
    assert_eq!(run(&["match", "--claude"], quiet), "");

    // A compaction drops what the session got: it may come again.
    run(
        &["context"],
        serde_json::json!({"cwd": tmp.path(), "session_id": "aaaaaaaa-1", "source": "compact"}),
    );
    assert!(run(&["match"], ssh("aaaaaaaa-1")).contains("laptop-access"));

    assert!(
        run(
            &["--human", "trigger", "laptop-access", ".*"],
            serde_json::json!({})
        )
        .is_empty(),
        "a trigger that matches everything is refused"
    );
    assert!(
        run(
            &[
                "--human",
                "trigger",
                "laptop-access",
                "pop-os",
                "aq_spark",
                "oryx"
            ],
            serde_json::json!({})
        )
        .contains("pop-os|aq_spark|oryx")
    );
    assert!(
        run(
            &["--human", "match", "scp model.bin oryx:"],
            serde_json::json!({})
        )
        .contains("pushed   laptop-access (matched `oryx`)")
    );

    // agy's tool hooks can't speak to the model: the memory waits for the next model call.
    let agy = |event: &str, more: serde_json::Value| {
        let mut hook = serde_json::json!({"cwd": tmp.path(), "conversationId": "eeeeeeee-5", "hookEventName": event});
        hook.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        run(&["match", "--agy"], hook)
    };
    let injected = |out: &str| {
        let out: serde_json::Value = serde_json::from_str(out).unwrap();
        out["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let call = |name: &str, args: serde_json::Value| serde_json::json!({"toolCall": {"name": name, "args": args}});
    let turn =
        |n: u32| serde_json::json!({"invocationNum": n, "lastUserInput": "check the laptop"});
    assert_eq!(agy("PreInvocation", turn(0)), "");
    let own = serde_json::json!({"ServerName": "hippo_hippo", "ToolName": "remember", "Arguments": {"content": "ssh pop-os"}});
    assert_eq!(agy("PreToolUse", call("call_mcp_tool", own)), "");
    assert_eq!(
        agy("PreInvocation", turn(1)),
        "",
        "hippo's own tools bring nothing up"
    );
    let ssh = call(
        "run_command",
        serde_json::json!({"CommandLine": "ssh pop-os uptime"}),
    );
    assert_eq!(agy("PreToolUse", ssh.clone()), "");
    assert!(injected(&agy("PreInvocation", turn(1))).contains("`laptop-access` applies here"));
    assert_eq!(agy("PreInvocation", turn(2)), "", "given once");
    assert_eq!(agy("PreToolUse", ssh), "");
    assert_eq!(agy("PreInvocation", turn(3)), "", "once per session");
    let start = serde_json::json!({"cwd": tmp.path(), "conversationId": "eeeeeeee-5", "hookEventName": "SessionStart"});
    assert!(injected(&run(&["context", "--agy"], start)).contains("- laptop-access [reference]"));

    let prompt = serde_json::json!({"cwd": tmp.path(), "session_id": "cccccccc-3", "hook_event_name": "UserPromptSubmit", "prompt": "copy it to aq_spark"});
    let out: serde_json::Value =
        serde_json::from_str(&run(&["match", "--claude"], prompt)).unwrap();
    assert_eq!(
        out["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    // Codex: Claude Code's payload, context added after the tool call, and its own tools skipped.
    let after = |tool: &str| serde_json::json!({"cwd": tmp.path(), "session_id": "ffffffff-6", "hook_event_name": "PostToolUse", "tool_name": tool, "tool_input": {"command": "ssh pop-os uptime"}, "tool_response": "up 3 days"});
    assert_eq!(run(&["match", "--codex"], after("mcp__hippo__recall")), "");
    let out: serde_json::Value =
        serde_json::from_str(&run(&["match", "--codex"], after("Bash"))).unwrap();
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(
        out["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("laptop-access")
    );
    let start = serde_json::json!({"cwd": tmp.path(), "session_id": "ffffffff-6", "hook_event_name": "SessionStart", "source": "startup"});
    assert!(run(&["context", "--codex"], start).contains("- laptop-access [reference]"));

    let log = std::fs::read_to_string(v.root.join(".hippo/log.jsonl")).unwrap();
    assert_eq!(
        log.lines().filter(|l| l.contains("\"pushed\":")).count(),
        6,
        "{log}"
    );
    assert!(
        log.contains(
            r#""action":"recall","name":"laptop-access","shared":"full text","pushed":"pop-os""#
        ),
        "{log}"
    );

    // A prompt points at a memory the session's index didn't describe, and only then.
    v.remember(&mem("release-checklist", "cargo publish"))
        .unwrap();
    let ask = |session: &str| serde_json::json!({"cwd": tmp.path(), "session_id": session, "prompt": "where is the release checklist?"});
    assert!(run(&["match"], ask("dddddddd-4")).contains("- release-checklist [reference]"));
    assert!(
        run(
            &["context"],
            serde_json::json!({"cwd": tmp.path(), "session_id": "eeeeeeee-5", "source": "startup"})
        )
        .contains("- release-checklist ")
    );
    assert_eq!(run(&["match"], ask("eeeeeeee-5")), "");
}
