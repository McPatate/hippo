use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use hippo::backup::{self, RestoreOptions};
use hippo::change::Pending;
use hippo::config::{self, GlobalConfig, RemoteConfig};
use hippo::crypto::Key;
use hippo::index::Index;
use hippo::memory::{KINDS, Memory};
use hippo::remote::Remote;
use hippo::ui::{self, bold, dim, green, red, yellow};
use hippo::util::{expand_tilde, pretty_path};
use hippo::vault::Vault;
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "hippo",
    version,
    about = "🦛 Your AI memory as plain files you own — encrypted, backed up, portable."
)]
struct Cli {
    /// Vault folder (default: from ~/.hippo/config.toml, else ~/.hippo/memory)
    #[arg(long, global = true, env = "HIPPO_VAULT")]
    vault: Option<PathBuf>,
    /// Machine-readable mode: JSON on stdout, no prompts, no colors.
    /// Auto-enabled when an AI agent environment is detected (AI_AGENT, CLAUDECODE, …).
    #[arg(long, global = true, env = "HIPPO_AGENT_MODE", value_parser = clap::builder::BoolishValueParser::new())]
    agent: bool,
    /// Force human mode even inside an agent environment
    #[arg(long, global = true, conflicts_with = "agent")]
    human: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new vault (and its key, and optionally a private HF bucket)
    Init {
        #[arg(long)]
        path: Option<PathBuf>,
        /// Back up to this bucket (`username/name`) or folder
        #[arg(long)]
        remote: Option<String>,
        /// Do not configure backups
        #[arg(long, conflicts_with = "remote")]
        no_remote: bool,
        /// Accept defaults, no prompts
        #[arg(short, long)]
        yes: bool,
    },
    /// Show local / uploaded / verified state
    Status,
    /// Save or update a memory (content from -m, stdin, or $EDITOR)
    Add {
        name: String,
        #[arg(short, long)]
        message: Option<String>,
        #[arg(short, long)]
        description: Option<String>,
        #[arg(short = 't', long = "type", default_value = "note")]
        kind: String,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// `all`, `private` (never shown to agents), `project` (this folder's) or `project:<key>`
        #[arg(long)]
        visibility: Option<String>,
        /// Save even if it looks like it contains a secret (humans only)
        #[arg(long)]
        allow_secret: bool,
    },
    /// When to push a memory to agents: regexes matched against their tool calls and your prompts (none: stop pushing it)
    Trigger { name: String, patterns: Vec<String> },
    /// Scan all memories and history for secrets (heuristic + trufflehog if installed, offline)
    Scan,
    /// Recent actions on this vault (saves, backups, restores, merges…)
    Log {
        #[arg(short, long, default_value_t = 20)]
        n: usize,
        /// Only actions by this agent (e.g. `claude-code`): what it read and wrote
        #[arg(long)]
        by: Option<String>,
    },
    /// List memories
    Ls {
        #[arg(short = 't', long = "type")]
        kind: Option<String>,
    },
    /// Print a memory
    Show { name: String },
    /// Projects that `project:<key>` memories are scoped to, and the folders they match
    Project {
        #[command(subcommand)]
        cmd: Option<ProjectCmd>,
    },
    /// Approve or reject what agents changed (agent writes are drafts until you do)
    Review,
    /// Full-text search
    Search {
        query: Vec<String>,
        #[arg(short, long, default_value_t = 10)]
        limit: usize,
    },
    /// Remove a memory (kept in history and existing backups)
    Rm { name: String },
    /// Commit edits made directly to the files
    Save {
        #[arg(short, long, default_value = "save")]
        message: String,
    },
    /// Save, encrypt and upload, then verify the upload
    Backup,
    /// Pull other devices' changes, merge, then back up
    Sync,
    /// Rebuild a vault from a backup (new machine, lost disk…)
    Restore {
        /// Bucket (`username/name`) or folder to restore from
        from: String,
        /// Destination folder (default: ~/.hippo/memory)
        #[arg(long)]
        to: Option<PathBuf>,
        #[arg(long)]
        vault_id: Option<String>,
        #[arg(long)]
        device: Option<String>,
    },
    /// Configure where backups go
    Remote {
        #[command(subcommand)]
        cmd: RemoteCmd,
    },
    /// Show the key's location and how to back it up
    Key {
        /// Print the secret key (human-only, to copy into a password manager)
        #[arg(long)]
        reveal: bool,
    },
    /// Import memories from another agent (read-only on the source; nothing is deleted)
    Import {
        #[command(subcommand)]
        source: ImportSource,
    },
    /// Sign in with Hugging Face (browser; --device for SSH/headless)
    Login {
        #[arg(long)]
        device: bool,
    },
    /// Forget hippo's Hugging Face sign-in (does not touch `hf auth login`)
    Logout,
    /// One-line status for harnesses (Claude Code `statusLine`): last memory action + backup state
    Statusline {
        /// Run your existing status line command (gets the same stdin) and append hippo to its last line
        #[arg(long)]
        wrap: Option<String>,
        #[arg(long, hide = true, env = "HIPPO_PIXEL", value_parser = clap::builder::BoolishValueParser::new())]
        pixel: bool,
        /// Serve the status line to Codex (an MCP status line provider on stdio)
        #[arg(long, conflicts_with = "wrap")]
        codex: bool,
    },
    /// Memory index for an agent's new or compacted session
    Context {
        /// First collect what Claude Code's auto memory wrote since (as drafts to review)
        #[arg(long)]
        claude: bool,
        /// Read and answer in agy's hook format
        #[arg(long, conflicts_with = "claude")]
        agy: bool,
        /// Codex's hook (Claude Code's format, without the auto memory)
        #[arg(long, conflicts_with_all = ["claude", "agy"])]
        codex: bool,
    },
    /// Memories to push to an agent for what it is doing (a harness hook's JSON on stdin: a tool call or a prompt)
    Match {
        /// Answer in Claude Code's hook format
        #[arg(long)]
        claude: bool,
        /// Read and answer in agy's hook format
        #[arg(long, conflicts_with = "claude")]
        agy: bool,
        /// Answer in Codex's hook format (Claude Code's)
        #[arg(long, conflicts_with_all = ["claude", "agy"])]
        codex: bool,
        /// Try a command, path or prompt by hand: which memories would it bring up here?
        text: Option<String>,
    },
    /// Connect hippo to an agent harness (MCP + memory instructions + optional status line)
    Connect {
        /// Which harnesses hippo can connect, and whether each is connected (changes nothing)
        #[arg(long)]
        list: bool,
        #[command(subcommand)]
        harness: Option<Harness>,
    },
    /// Undo `hippo connect` (restores anything it changed)
    Disconnect {
        #[command(subcommand)]
        harness: Harness,
    },
    /// Meet your hippo buddy: name it, pick a color (shown by `statusline --pixel`)
    Buddy {
        #[arg(long)]
        name: Option<String>,
        /// lavender, pink, gray, blue
        #[arg(long)]
        color: Option<String>,
    },
    /// Update hippo to the latest release (prebuilt binary)
    Update,
    /// Run the MCP server on stdio (Claude Code, pi, agy, OpenCode, Codex, ChatGPT desktop, Cursor…)
    Mcp,
    /// Show backup storage usage (pruning: human-only, not implemented yet)
    Compact {
        #[arg(long)]
        prune: bool,
    },
}

#[derive(Subcommand)]
enum Harness {
    /// Claude Code
    Claude {
        /// Don't touch the status line
        #[arg(long)]
        no_statusline: bool,
        /// Plain one-line status, without the pixel hippo buddy
        #[arg(long)]
        no_pixel: bool,
        /// The pixel hippo buddy is the default now
        #[arg(long, hide = true)]
        pixel: bool,
    },
    /// pi (MCP + AGENTS.md + session/compaction context extension + footer + skill)
    Pi {
        /// One plain line in the footer, without the pixel hippo buddy
        #[arg(long)]
        no_pixel: bool,
    },
    /// Antigravity CLI (a `hippo` plugin: MCP + rules + session context and triggered memories + skill; status line)
    Agy {
        /// Don't touch the status line
        #[arg(long)]
        no_statusline: bool,
        /// Plain one-line status, without the pixel hippo buddy
        #[arg(long)]
        no_pixel: bool,
    },
    /// OpenCode (a `hippo` plugin: MCP + instructions + session context and triggered memories + status line; skill)
    Opencode {
        /// Don't add hippo to the TUI's footer
        #[arg(long)]
        no_statusline: bool,
        /// One plain line in the footer, without the pixel hippo buddy
        #[arg(long)]
        no_pixel: bool,
    },
    /// Codex CLI (MCP + AGENTS.md + hooks: session context and triggered memories + skill; status line provider)
    Codex {
        /// Don't register the status line provider
        #[arg(long)]
        no_statusline: bool,
        /// One plain line in the footer, without the pixel hippo buddy
        #[arg(long)]
        no_pixel: bool,
    },
}

#[derive(Subcommand)]
enum ImportSource {
    /// Claude Code file memories (~/.claude/projects/*/memory/*.md)
    ClaudeCode {
        #[arg(long)]
        from: Option<PathBuf>,
        /// Show what would be imported
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// Add a folder to a project (default: the current folder); its repo is recognized anywhere
    Link { key: String, dir: Option<PathBuf> },
}

#[derive(Subcommand)]
enum RemoteCmd {
    /// `username/bucket` (HF, created private if missing) or a folder
    Set {
        target: String,
    },
    Show,
}

/// Output sink: human (stderr/stdout, colors) or agent (one JSON object on stdout).
struct Out {
    agent: bool,
}

impl Out {
    /// A human at a terminal (no agent environment, not agent mode).
    fn sees_all(&self) -> bool {
        !self.agent && hippo::safety::detected_agent().is_none()
    }

    /// Agents see every memory but the private ones (same rule as MCP); humans see all.
    /// Keyed on the agent environment, not the output mode, so `--human` is no way around it.
    fn sees(&self, m: &Memory) -> bool {
        self.sees_all() || (m.status() != Some("forget") && m.readable())
    }

    /// A pending change this caller may review.
    fn sees_change(&self, v: &Vault, p: &Pending) -> bool {
        self.sees_all() || p.readable(v)
    }

    /// Who is writing: `None` for the user, else the agent (its changes wait for review).
    fn writer(&self) -> Option<String> {
        (!self.sees_all()).then(|| hippo::safety::agent_name().unwrap_or_else(|| "agent".into()))
    }

    /// Human message (suppressed in agent mode).
    fn say(&self, s: impl AsRef<str>) {
        if !self.agent {
            eprintln!("{}", s.as_ref());
        }
    }
    /// Final result: JSON in agent mode, `human` text otherwise.
    fn done(&self, data: Value, human: impl FnOnce() -> String) {
        if self.agent {
            let mut obj = json!({"ok": true});
            if let (Some(o), Value::Object(d)) = (obj.as_object_mut(), data) {
                o.extend(d);
            }
            println!("{obj}");
        } else {
            let h = human();
            if !h.is_empty() {
                print!("{h}");
                if !h.ends_with('\n') {
                    println!();
                }
            }
        }
    }
}

fn vault_path(cli: &Cli) -> Result<PathBuf> {
    if let Some(v) = &cli.vault {
        return Ok(v.clone());
    }
    Ok(GlobalConfig::load()?
        .default_vault
        .unwrap_or_else(config::default_vault_path))
}

fn open_vault(cli: &Cli) -> Result<Vault> {
    let p = vault_path(cli)?;
    if !p.exists() {
        bail!(
            "no vault at {}\n  → Create one with `hippo init`, or restore one with `hippo restore <bucket>`",
            pretty_path(&p)
        );
    }
    Vault::open(&p)
}

fn prompt(question: &str, default: &str) -> Result<String> {
    eprint!("{question} {} ", dim(&format!("[{default}]")));
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let line = line.trim();
    Ok(if line.is_empty() {
        default.to_string()
    } else {
        line.to_string()
    })
}

fn confirm(question: &str) -> Result<bool> {
    let a = prompt(question, "Y/n")?.to_lowercase();
    Ok(!matches!(a.as_str(), "n" | "no"))
}

fn confirm_default_no(question: &str) -> Result<bool> {
    let a = prompt(question, "y/N")?.to_lowercase();
    Ok(matches!(a.as_str(), "y" | "yes"))
}

async fn hf_username() -> Result<String> {
    let client = hippo::auth::hf_client()?;
    let user = client.whoami().send().await.map_err(|e| anyhow::anyhow!("not signed in to Hugging Face ({e})\n  → Run `hippo login` (or `hf auth login`), then retry"))?;
    Ok(user.username)
}

/// Make sure the target exists and is private; return its config.
async fn setup_remote(out: &Out, target: &str) -> Result<RemoteConfig> {
    let rc = RemoteConfig::parse(target)?;
    if let RemoteConfig::Hf { bucket } = &rc {
        let (owner, name) = bucket.split_once('/').unwrap();
        let client = hippo::auth::hf_client()?;
        client
            .create_bucket()
            .namespace(owner)
            .name(name)
            .private(true)
            .exist_ok(true)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("cannot create bucket {bucket}: {e}\n  → Check `hf auth login` uses a token with write access"))?;
        let info = client
            .bucket(owner, name)
            .info()
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("cannot read bucket {bucket}: {e}"))?;
        if !info.private {
            out.say(yellow(&format!("⚠️  bucket {bucket} is PUBLIC. Data is encrypted, but make it private: `hf buckets settings {bucket} --private`")));
        }
    }
    Ok(rc)
}

fn read_body(agent: bool, message: Option<String>, existing: Option<&str>) -> Result<String> {
    if let Some(m) = message {
        return Ok(m);
    }
    if !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    if agent {
        bail!("no content given\n  → pass -m \"...\" or pipe the content on stdin");
    }
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let tmp = std::env::temp_dir().join(format!("hippo-{}.md", hippo::util::random_hex(4)));
    std::fs::write(&tmp, existing.unwrap_or(""))?;
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&tmp)
        .status()?;
    let body = std::fs::read_to_string(&tmp)?;
    let _ = std::fs::remove_file(&tmp);
    if !status.success() {
        bail!("editor exited with an error; nothing saved");
    }
    Ok(body)
}

/// The review diff in `less`, the decision fixed at the bottom: `y` → `Some(true)`, `n` →
/// `Some(false)`, `q` → `None` (later). `Err` when `less` can't, so the caller asks plainly.
fn page_review(v: &Vault, diff: &str, n: usize) -> Result<Option<bool>> {
    let dir = v.meta_dir().join("review-view");
    std::fs::create_dir_all(&dir)?;
    let (keys, text) = (dir.join("keys"), dir.join("changes.diff"));
    std::fs::write(&keys, "#command\ny quit y\nn quit n\n")?;
    std::fs::write(&text, diff)?;
    let s = if n == 1 { "" } else { "s" };
    // `?`, `:`, `.` and `%` mean something in a less prompt.
    let prompt = format!(" Apply {n} change{s}?  y apply all · n undo all · q later ")
        .replace('?', "\\?")
        .replace(':', "\\:")
        .replace('.', "\\.");
    let status = std::process::Command::new("less")
        .env("LESSCHARSET", "utf-8")
        .arg(format!("--lesskey-src={}", keys.display()))
        .args([
            "-R",
            "--mouse",
            "--use-color",
            "-DPky",
            "-~",
            &format!("-Ps{prompt}"),
        ])
        .arg(&text)
        .status();
    let _ = std::fs::remove_dir_all(&dir);
    match status?.code() {
        Some(121) => Ok(Some(true)),
        Some(110) => Ok(Some(false)),
        Some(0) => Ok(None),
        c => bail!("less exited with {c:?}"),
    }
}

fn status_json(v: &Vault, s: &backup::Status) -> Value {
    json!({
        "vault": v.root,
        "local": {"unsaved_files": s.dirty_files, "unbacked_commits": s.unverified_commits},
        "uploaded": {"seq": s.state.uploaded_seq, "at": s.state.uploaded_at},
        "verified": {"seq": s.state.verified_seq, "at": s.state.verified_at},
        "pending": s.state.pending.as_ref().map(|p| p.seq),
        "last_error": s.state.last_error,
        "conflicts": s.conflicts,
        "secret_findings": hippo::secrets::load_findings(&v.root),
        "remote": s.remote.as_ref().map(|r| r.display()),
        "backed_up": s.remote.is_some() && s.dirty_files == 0 && s.unverified_commits == 0 && s.state.pending.is_none(),
    })
}

#[derive(serde::Serialize)]
struct ImportReport {
    new: usize,
    updated: usize,
    unchanged: usize,
    /// Left out: they look like they hold a secret.
    secret: usize,
    commit: Option<String>,
    backup_seq: Option<u64>,
    memories: Vec<hippo::import::Planned>,
}

/// Bring Claude Code's memory files in line with hippo after the user's decisions.
fn claude_follows(v: &Vault, out: &Out) {
    let from = hippo::import::default_claude_dir();
    if !from.is_dir() {
        return;
    }
    match hippo::import::write_back_claude(v, &from) {
        Ok(w) if !w.updated.is_empty() || !w.removed.is_empty() => out.say(format!(
            "{} Claude Code's memory follows: {} updated, {} removed",
            green("✓"),
            w.updated.len(),
            w.removed.len()
        )),
        Ok(_) => {}
        Err(e) => out.say(yellow(&format!(
            "Claude Code's memory files not updated: {e:#}"
        ))),
    }
}

async fn import_claude(
    v: &Vault,
    from: &std::path::Path,
    dry_run: bool,
    agent: Option<&str>,
) -> Result<ImportReport> {
    use hippo::import::{Status, count};
    let (plans, commit) = hippo::import::plan_and_import_claude(v, from, dry_run, agent)?;
    if commit.is_some() {
        hippo::log::record(
            &v.root,
            "import",
            json!({"source": "claude-code", "new": count(&plans, Status::New), "updated": count(&plans, Status::Updated)}),
        );
    }
    let mut backup_seq = None;
    if commit.is_some() && v.config.remote.is_some() {
        let (key, remote, _) = remote_for(v)?;
        backup_seq = backup::backup(v, &key, &remote).await?.seq;
    }
    Ok(ImportReport {
        new: count(&plans, Status::New),
        updated: count(&plans, Status::Updated),
        unchanged: count(&plans, Status::Unchanged),
        secret: count(&plans, Status::Secret),
        commit,
        backup_seq,
        memories: plans,
    })
}

/// Vaults already in `target` (empty if the bucket doesn't exist yet or can't be listed).
async fn existing_vaults(target: &str) -> Vec<hippo::backup::VaultManifest> {
    let Ok(rc) = RemoteConfig::parse(target) else {
        return vec![];
    };
    let Ok(remote) = Remote::open(&rc) else {
        return vec![];
    };
    backup::list_vaults(&remote).await.unwrap_or_default()
}

async fn cmd_init(
    out: &Out,
    cli: &Cli,
    path: Option<PathBuf>,
    remote: Option<String>,
    no_remote: bool,
    yes: bool,
) -> Result<()> {
    let interactive = !yes && !out.agent && std::io::stdin().is_terminal();
    let ask = |q: &str| -> Result<bool> { if interactive { confirm(q) } else { Ok(true) } };
    out.say(format!(
        "\n  {} — your memory, your files, your keys.\n",
        bold("🦛 hippo")
    ));

    let default_path = path
        .or(cli.vault.clone())
        .unwrap_or_else(config::default_vault_path);
    let path = if interactive {
        expand_tilde(&prompt(
            "Where should your vault live?",
            &pretty_path(&default_path),
        )?)
    } else {
        default_path
    };
    let kp = config::key_path();
    let mut key_created = false;
    let mut outcome = "created";
    let mut first_backup = None;

    let vault = if hippo::config::VaultConfig::load(&path).is_ok() {
        // Re-running init on a set-up machine is fine: skip to the integration steps.
        outcome = "existing";
        out.say(format!(
            "  {} vault already set up at {}",
            green("✓"),
            pretty_path(&path)
        ));
        Vault::open(&path)?
    } else {
        // Where would backups go?
        let target = if no_remote {
            None
        } else if let Some(r) = remote {
            Some(r)
        } else {
            let mut who = hf_username().await;
            if who.is_err()
                && interactive
                && hippo::auth::client_id().is_some()
                && confirm("Sign in with Hugging Face to enable encrypted backups?")?
            {
                login(out, !hippo::auth::can_open_browser()).await?;
                who = hf_username().await;
            }
            match who {
                Ok(user) => Some(format!("{user}/hippo")),
                Err(e) => {
                    out.say(format!(
                        "  {} backups not configured: {}",
                        yellow("!"),
                        e.to_string().lines().next().unwrap_or("")
                    ));
                    out.say(
                        "    → later: `hf auth login` then `hippo remote set <username>/hippo`",
                    );
                    None
                }
            }
        };
        let found = match &target {
            Some(t) => existing_vaults(t).await,
            None => vec![],
        };
        let key = kp.exists().then(|| Key::load(&kp)).transpose()?;
        let mine = key
            .as_ref()
            .and_then(|k| found.iter().find(|m| m.recipient == k.recipient()));

        if let (Some(t), Some(k), Some(m)) = (&target, &key, mine) {
            // Recovery: this key's vault is already in the bucket.
            out.say(format!(
                "  {} found your vault in {} (created {})",
                green("✓"),
                RemoteConfig::parse(t)?.display(),
                m.created_at.format("%Y-%m-%d")
            ));
            if !ask("Restore it here?")? {
                bail!(
                    "not restoring, nothing changed\n  → Pick another vault location, or `hippo init --no-remote` for a separate local vault"
                );
            }
            let rc = RemoteConfig::parse(t)?;
            let r = backup::restore(
                &Remote::open(&rc)?,
                &rc,
                k,
                &path,
                backup::RestoreOptions {
                    vault_id: Some(m.vault_id.clone()),
                    device: None,
                },
            )
            .await?;
            outcome = "restored";
            out.say(format!(
                "  {} restored {} memories from {} backup(s)",
                green("✓"),
                r.vault.list()?.len(),
                r.bundles
            ));
            r.vault
        } else {
            if !found.is_empty() {
                let why = if key.is_some() {
                    "a different key"
                } else {
                    "a key that isn't on this machine"
                };
                out.say(yellow(&format!(
                    "  ⚠ {} has hippo backups encrypted to {why}.",
                    target.as_deref().unwrap_or("")
                )));
                out.say(format!(
                    "    If you have that key, put it at {} and rerun `hippo init`.",
                    pretty_path(&kp)
                ));
                if !interactive && !yes {
                    bail!(
                        "refusing to create a second vault next to existing backups\n  → Restore your key first, or rerun with --yes to create a new vault (old backups stay untouched)"
                    );
                }
                if interactive
                    && !confirm_default_no(
                        "Create a new vault anyway? Old backups stay untouched.",
                    )?
                {
                    bail!("nothing changed");
                }
            }
            let key = match key {
                Some(k) => k,
                None => {
                    key_created = true;
                    Key::generate(&kp)?
                }
            };
            let mut vault = Vault::init(&path, &key)?;
            out.say(format!(
                "  {} vault created at {}",
                green("✓"),
                pretty_path(&path)
            ));
            if key_created {
                out.say(format!(
                    "  {} key created at {}\n",
                    green("✓"),
                    pretty_path(&kp)
                ));
                out.say(format!("{}\n", yellow(ui::KEY_DISCLAIMER)));
            } else {
                out.say(format!(
                    "  {} using existing key {}",
                    green("✓"),
                    pretty_path(&kp)
                ));
            }
            if let Some(t) = target {
                if ask(&format!(
                    "Back up (encrypted) to a private Hugging Face bucket {}?",
                    bold(&t)
                ))? {
                    let rc = setup_remote(out, &t).await?;
                    vault.config.remote = Some(rc.clone());
                    vault.config.save(&vault.root)?;
                    let r = backup::backup(&vault, &key, &Remote::open(&rc)?).await?;
                    first_backup = r.seq;
                    out.say(format!(
                        "  {} first backup verified in {}",
                        green("✓"),
                        rc.display()
                    ));
                }
            }
            vault
        }
    };
    let mut gc = GlobalConfig::load()?;
    if gc.default_vault.is_none() || interactive {
        gc.default_vault = Some(path.clone());
        gc.save()?;
    }

    // Agent integration + import.
    let mut connected = None;
    if hippo::connect::claude_available() {
        if hippo::connect::mcp_connected() {
            out.say(format!("  {} Claude Code already connected", green("✓")));
        } else if (interactive || yes)
            && ask("Connect Claude Code? (memory tools, memory instructions, status line)")?
        {
            let r = hippo::connect::connect_claude(true, true)?;
            out.say(format!(
                "  {} Claude Code connected: MCP {} · instructions {} · status line {}",
                green("✓"),
                r.mcp,
                r.instructions,
                r.statusline
            ));
            connected = Some(r);
        }
    }
    let mut pi_connected = hippo::connect::pi::mcp_connected();
    if hippo::connect::pi::available() {
        if pi_connected {
            out.say(format!("  {} pi already connected", green("✓")));
        } else if (interactive || yes)
            && ask("Connect pi? (memory tools, instructions, session context, footer)")?
        {
            let r = hippo::connect::pi::connect(true)?;
            out.say(format!(
                "  {} pi connected: MCP {} · instructions {} · context {}",
                green("✓"),
                r.mcp,
                r.instructions,
                r.session_start
            ));
            pi_connected = true;
        }
    }
    let mut agy_connected = hippo::connect::agy::connected();
    if hippo::connect::agy::available() {
        if agy_connected {
            out.say(format!("  {} agy already connected", green("✓")));
        } else if (interactive || yes)
            && ask("Connect agy? (memory tools, instructions, session context)")?
        {
            let r = hippo::connect::agy::connect(true, true)?;
            out.say(format!(
                "  {} agy connected: MCP {} · instructions {} · context {}",
                green("✓"),
                r.mcp,
                r.instructions,
                r.session_start
            ));
            agy_connected = true;
        }
    }
    let mut opencode_connected = hippo::connect::opencode::connected();
    if hippo::connect::opencode::available() {
        if opencode_connected {
            out.say(format!("  {} opencode already connected", green("✓")));
        } else if (interactive || yes)
            && ask("Connect opencode? (memory tools, instructions, session context, status line)")?
        {
            let r = hippo::connect::opencode::connect(true, true)?;
            out.say(format!(
                "  {} opencode connected: plugin {} · skill {}",
                green("✓"),
                r.session_start,
                r.skill
            ));
            opencode_connected = true;
        }
    }
    let mut codex_connected = hippo::connect::codex::connected();
    if hippo::connect::codex::available() {
        if codex_connected {
            out.say(format!("  {} codex already connected", green("✓")));
        } else if (interactive || yes)
            && ask("Connect codex? (memory tools, instructions, session context, status line)")?
        {
            let r = hippo::connect::codex::connect(true, true)?;
            out.say(format!(
                "  {} codex connected: hooks {} · skill {}",
                green("✓"),
                r.session_start,
                r.skill
            ));
            codex_connected = true;
        }
    }
    let any_connected = connected.is_some()
        || hippo::connect::mcp_connected()
        || pi_connected
        || agy_connected
        || opencode_connected
        || codex_connected;
    let mut imported = None;
    let from = hippo::import::default_claude_dir();
    if from.is_dir() {
        let plan = import_claude(&vault, &from, true, out.writer().as_deref()).await?;
        let todo = plan.new + plan.updated;
        if todo > 0
            && (interactive || yes)
            && ask(&format!(
                "Import {todo} memories from Claude Code? (read-only: Claude's copies stay)"
            ))?
        {
            let r = import_claude(&vault, &from, false, out.writer().as_deref()).await?;
            out.say(format!(
                "  {} imported {} new, {} updated",
                green("✓"),
                r.new,
                r.updated
            ));
            imported = Some(r);
        } else if todo > 0 {
            // Not these: only what Claude writes from now on is collected.
            hippo::import::skip_claude(&vault, &from)?;
        }
    }

    out.done(
        json!({
            "vault": path, "outcome": outcome, "key": kp, "key_created": key_created,
            "remote": vault.config.remote.as_ref().map(|r| r.display()), "first_backup": first_backup,
            "claude": connected, "pi": pi_connected, "agy": agy_connected, "opencode": opencode_connected, "codex": codex_connected,
            "imported": imported.as_ref().map(|r| json!({"new": r.new, "updated": r.updated})),
        }),
        || {
            let s = backup::status(&vault).map(|s| ui::status_text(&vault, &s, ui::color())).unwrap_or_default();
            let next = if any_connected {
                "Restart the connected agent to load hippo, then ask it to remember something."
            } else {
                "Connect an agent: `hippo connect claude`, `pi`, `agy`, `opencode` or `codex`"
            };
            // Fresh keys get the full warning above; otherwise a short nudge, every time.
            let nudge = if key_created { String::new() } else { format!("  🔑 {}\n", yellow(&format!("Don't forget to safekeep your key: {} (`hippo key`)", pretty_path(&kp)))) };
            format!("\n{s}\n{nudge}  {next}\n")
        },
    );
    Ok(())
}

async fn login(out: &Out, device: bool) -> Result<String> {
    let say = |s: &str| out.say(format!("  {s}"));
    if device {
        hippo::auth::login_device(say).await?;
    } else {
        hippo::auth::login_browser(say).await?;
    }
    let user = hf_username().await?;
    out.say(format!("  {} signed in as {}", green("✓"), bold(&user)));
    Ok(user)
}

fn remote_for(v: &Vault) -> Result<(Key, Remote, RemoteConfig)> {
    let rc = v
        .config
        .remote
        .clone()
        .context("backups are not configured\n  → `hippo remote set <username>/hippo`")?;
    Ok((Key::load(&config::key_path())?, Remote::open(&rc)?, rc))
}

fn portable_report(r: &hippo::connect::HarnessReport) -> String {
    let mut lines = format!(
        "  MCP          {}\n  instructions {}\n  context      {}\n  skill        {}",
        r.mcp, r.instructions, r.session_start, r.skill
    );
    if !r.statusline.is_empty() {
        lines += &format!("\n  status line  {}", r.statusline);
    }
    lines
}

fn portable_connected(name: &str, r: &hippo::connect::HarnessReport) -> String {
    format!(
        "{} {name} connected\n{}\n  → Restart {name} (or reload its configuration) to load hippo. Undo anytime: `hippo disconnect {name}`",
        green("✓"),
        portable_report(r)
    )
}

fn portable_disconnected(name: &str, r: &hippo::connect::HarnessReport) -> String {
    format!(
        "{} {name} disconnected\n{}\n  Your vault and backups are untouched.",
        green("✓"),
        portable_report(r)
    )
}

async fn run(cli: &Cli, out: &Out) -> Result<()> {
    let Some(cmd) = &cli.cmd else {
        return match open_vault(cli) {
            Ok(v) => {
                let s = backup::status(&v)?;
                out.done(status_json(&v, &s), || ui::status_text(&v, &s, ui::color()));
                Ok(())
            }
            Err(_) => {
                out.done(json!({"vault": null}), || "🦛 No vault yet. `hippo init` creates one; `hippo restore <bucket>` recovers one.".into());
                Ok(())
            }
        };
    };
    match cmd {
        Cmd::Init {
            path,
            remote,
            no_remote,
            yes,
        } => cmd_init(out, cli, path.clone(), remote.clone(), *no_remote, *yes).await,
        Cmd::Status => {
            let v = open_vault(cli)?;
            let s = backup::status(&v)?;
            out.done(status_json(&v, &s), || ui::status_text(&v, &s, ui::color()));
            Ok(())
        }
        Cmd::Statusline {
            pixel, codex: true, ..
        } => {
            let p = vault_path(cli).unwrap_or_else(|_| config::default_vault_path());
            hippo::connect::codex::serve_statusline(&p, *pixel)
        }
        Cmd::Statusline { wrap, pixel, .. } => {
            // Harnesses pass session JSON on stdin: drain it, and forward it to a wrapped command.
            let mut input = Vec::new();
            if !std::io::stdin().is_terminal() {
                let _ = std::io::stdin().read_to_end(&mut input);
            }
            let color = std::env::var_os("NO_COLOR").is_none();
            let p = vault_path(cli).unwrap_or_else(|_| config::default_vault_path());
            let now = chrono::Utc::now();
            let theirs = wrap.as_ref().and_then(|cmd| {
                let mut child = std::process::Command::new("sh")
                    .args(["-c", cmd])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok()?;
                child.stdin.take()?.write_all(&input).ok()?;
                let out = child.wait_with_output().ok()?;
                let s = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
                (!s.is_empty()).then_some(s)
            });
            let Some(snap) = hippo::statusline::snapshot(&p) else {
                println!(
                    "{}🦛 no vault · run `hippo init`",
                    theirs.map(|t| format!("{t}  ")).unwrap_or_default()
                );
                return Ok(());
            };
            if *pixel {
                // Their status line above, the buddy block below.
                if let Some(t) = theirs {
                    println!("{t}");
                }
                println!("{}", hippo::statusline::buddy(&snap, color, now));
            } else {
                // One row: their last line, then ours.
                let ours = hippo::statusline::line(&snap, color, now);
                match theirs {
                    Some(t) => println!("{t}  {ours}"),
                    None => println!("{ours}"),
                }
            }
            Ok(())
        }
        Cmd::Context { claude, agy, codex } => {
            // Hook input on stdin: the session's working folder. Never fail a session start.
            let mut input = Vec::new();
            if !std::io::stdin().is_terminal() {
                let _ = std::io::stdin().read_to_end(&mut input);
            }
            let t = std::time::Instant::now();
            let mut hook = serde_json::from_slice::<Value>(&input).unwrap_or_default();
            if *agy {
                hook = hippo::connect::agy::hook(&hook);
            }
            let cwd = hook["cwd"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            let Ok(v) = vault_path(cli).and_then(|p| Vault::open(&p)) else {
                return Ok(());
            };
            let fail = |what: &str, e: anyhow::Error| {
                eprintln!("hippo: could not {what}: {e:#}");
                hippo::log::record(
                    &v.root,
                    "error",
                    json!({"in": "context", "what": what, "error": format!("{e:#}")}),
                );
            };
            let from = hippo::import::default_claude_dir();
            if *claude && from.is_dir() {
                use hippo::import::{Status, count};
                match hippo::import::plan_and_import_claude(&v, &from, false, Some("claude-code")) {
                    Ok((plans, Some(_))) => hippo::log::record(
                        &v.root,
                        "import",
                        json!({"source": "claude-code", "new": count(&plans, Status::New), "updated": count(&plans, Status::Updated), "secret": count(&plans, Status::Secret)}),
                    ),
                    Ok(_) => {}
                    Err(e) => fail("collect Claude Code's memories", e),
                }
                if let Err(e) = hippo::import::write_back_claude(&v, &from) {
                    fail("update Claude Code's memories", e);
                }
            }
            let scope = hippo::project::Scope::here(&v, &cwd);
            hippo::trigger::sweep(&v);
            if matches!(hook["source"].as_str(), Some("compact" | "clear")) {
                hippo::trigger::Seen::load(&v, hook["session_id"].as_str().unwrap_or_default())
                    .forget();
            }
            let idx = hippo::context::index(
                &v.list().unwrap_or_default(),
                &scope,
                hippo::context::BUDGET,
            );
            let names: Vec<&str> = idx
                .lines()
                .filter_map(|l| l.strip_prefix("- "))
                .filter(|l| !l.starts_with('…'))
                .filter_map(|l| l.split(' ').next())
                .collect();
            let total: usize = idx
                .split_whitespace()
                .nth(2)
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if let Some(session) = hook["session_id"].as_str().filter(|s| !s.is_empty()) {
                hippo::trigger::Seen::load(&v, session).indexed(&names);
            }
            let pending = if idx.is_empty() {
                0
            } else {
                v.pending_count().unwrap_or(0)
            };
            let mut d = json!({
                "count": names.len(), "cut": total.saturating_sub(names.len()), "shared": "descriptions",
                "source": hook["source"], "session": hook["session_id"].as_str().map(|s| &s[..s.len().min(8)]),
                "project": scope.keys.join("+"), "pending": pending, "ms": t.elapsed().as_millis(),
            });
            // The names only when the list changed, so a session start stays one short line.
            if hippo::context::changed(&v, &scope, &names) {
                d["names"] = json!(names);
            }
            hippo::log::record(&v.root, "context", d);
            let mut text = idx;
            if pending > 0 {
                let review = if hook["harness"] == "pi" {
                    "/skill:hippo review"
                } else if *codex {
                    "$hippo review"
                } else {
                    "/hippo review"
                };
                text += &format!(
                    "🦛 {pending} change(s) to the memory wait for the user's decision: suggest `{review}` when it fits.\n"
                );
            }
            if !*agy {
                print!("{text}");
            } else if !text.is_empty() {
                println!("{}", hippo::connect::agy::inject(text.trim_end()));
            }
            Ok(())
        }
        Cmd::Match {
            claude,
            agy,
            codex,
            text,
        } => {
            // Runs before every tool call: never fail one, and say nothing when nothing matches.
            let mut input = Vec::new();
            if text.is_none() && !std::io::stdin().is_terminal() {
                let _ = std::io::stdin().read_to_end(&mut input);
            }
            let t = std::time::Instant::now();
            let mut hook = match text {
                Some(text) => json!({"prompt": text, "tool_input": {"text": text}}),
                None => serde_json::from_slice::<Value>(&input).unwrap_or_default(),
            };
            if *agy {
                hook = hippo::connect::agy::hook(&hook);
            }
            let tool = hook["tool_name"].as_str();
            // agy names a plugin's server `<plugin>_<server>`.
            if tool.is_some_and(|n| {
                n.starts_with("mcp__hippo__") || n.starts_with("mcp__hippo_hippo__")
            }) {
                return Ok(());
            }
            let cwd = hook["cwd"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            let Ok(v) = vault_path(cli).and_then(|p| Vault::open(&p)) else {
                return Ok(());
            };
            let memories = v.list().unwrap_or_default();
            let scope = hippo::project::Scope::here(&v, &cwd);
            let eligible = hippo::trigger::eligible(&memories);
            if let Some(text) = text {
                let fired = hippo::trigger::fired(&eligible, text);
                let related = hippo::trigger::related(&eligible, text);
                out.done(
                    json!({"pushed": fired.iter().map(|(m, s)| json!({"name": m.name, "matched": s})).collect::<Vec<_>>(), "pointed": related.iter().map(|m| &m.name).collect::<Vec<_>>()}),
                    || {
                        let mut lines: Vec<String> = fired.iter().map(|(m, s)| format!("pushed   {} (matched `{s}`)", m.name)).collect();
                        lines.extend(related.iter().map(|m| format!("pointed  {} (as a prompt)", m.name)));
                        if lines.is_empty() { "nothing matches".into() } else { lines.join("\n") }
                    },
                );
                return Ok(());
            }
            let session = hook["session_id"].as_str().unwrap_or_default();
            let mut seen = hippo::trigger::Seen::load(&v, session);
            // agy: what its tool calls brought up waits for the next model call.
            let held = (*agy && tool.is_none()).then(|| seen.take_held()).flatten();
            let deliver = |text: &str| println!("{}", hippo::connect::agy::inject(text));
            let push = (tool.is_some() || hook["prompt"].is_string())
                .then(|| hippo::trigger::push(&eligible, &hook, &seen))
                .filter(|p| !p.is_empty());
            let Some(push) = push else {
                if let Some(held) = held {
                    deliver(&held);
                }
                return Ok(());
            };
            seen.add(&push);
            let (session, project) = (session.get(..8).unwrap_or(session), scope.keys.join("+"));
            for (m, matched) in &push.memories {
                hippo::log::record(
                    &v.root,
                    "recall",
                    json!({"name": m.name, "shared": "full text", "pushed": matched, "ms": t.elapsed().as_millis(), "project": project, "session": session}),
                );
            }
            if !push.pointers.is_empty() {
                let names: Vec<&str> = push.pointers.iter().map(|m| m.name.as_str()).collect();
                hippo::log::record(
                    &v.root,
                    "point",
                    json!({"names": names, "shared": "descriptions", "ms": t.elapsed().as_millis(), "project": project, "session": session}),
                );
            }
            if *agy && tool.is_some() {
                seen.hold(&push.render());
            } else if *agy {
                let held = held.map(|h| h + "\n\n").unwrap_or_default();
                deliver(&format!("{held}{}", push.render()));
            } else if *claude || *codex {
                let event =
                    hook["hook_event_name"]
                        .as_str()
                        .unwrap_or(if hook["prompt"].is_string() {
                            "UserPromptSubmit"
                        } else {
                            "PreToolUse"
                        });
                println!(
                    "{}",
                    json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": push.render()}})
                );
            } else {
                println!("{}", push.render());
            }
            Ok(())
        }
        Cmd::Connect { list: true, .. } => {
            let harnesses = [
                ("claude", hippo::connect::claude_connected()),
                ("pi", hippo::connect::pi::mcp_connected()),
                ("agy", hippo::connect::agy::connected()),
                ("opencode", hippo::connect::opencode::connected()),
                ("codex", hippo::connect::codex::connected()),
            ];
            out.done(
                json!({"harnesses": harnesses.iter().map(|(h, c)| json!({"harness": h, "connected": c})).collect::<Vec<_>>()}),
                || {
                    let line = |(h, c): &(&str, bool)| {
                        format!("{h:<10}{}", if *c { "connected" } else { "not connected" })
                    };
                    harnesses.iter().map(line).collect::<Vec<_>>().join("\n")
                },
            );
            Ok(())
        }
        Cmd::Connect { harness: None, .. } => {
            bail!(
                "which harness?\n  → `hippo connect claude`, `pi`, `agy`, `opencode` or `codex`; `hippo connect --list` shows their state"
            )
        }
        Cmd::Connect {
            harness:
                Some(Harness::Claude {
                    no_statusline,
                    no_pixel,
                    ..
                }),
            ..
        } => {
            let r = hippo::connect::connect_claude(!*no_statusline, !*no_pixel)?;
            out.done(json!(r), || {
                format!(
                    "{} Claude Code connected\n  MCP          {}\n  instructions {}\n  status line  {}\n  file access  {}\n  context      {}\n  skill        {}\n  → Restart Claude Code to load hippo. Undo anytime: `hippo disconnect claude`",
                    green("✓"), r.mcp, r.instructions, r.statusline, r.file_access, r.session_start, r.skill
                )
            });
            Ok(())
        }
        Cmd::Disconnect {
            harness: Harness::Claude { .. },
        } => {
            let r = hippo::connect::disconnect_claude()?;
            out.done(json!(r), || {
                format!(
                    "{} Claude Code disconnected\n  MCP          {}\n  instructions {}\n  status line  {}\n  file access  {}\n  context      {}\n  skill        {}\n  Your vault and backups are untouched.",
                    green("✓"), r.mcp, r.instructions, r.statusline, r.file_access, r.session_start, r.skill
                )
            });
            Ok(())
        }
        Cmd::Connect {
            harness: Some(Harness::Pi { no_pixel }),
            ..
        } => {
            let r = hippo::connect::pi::connect(!*no_pixel)?;
            out.done(json!(r), || portable_connected("pi", &r));
            Ok(())
        }
        Cmd::Disconnect {
            harness: Harness::Pi { .. },
        } => {
            let r = hippo::connect::pi::disconnect()?;
            out.done(json!(r), || portable_disconnected("pi", &r));
            Ok(())
        }
        Cmd::Connect {
            harness:
                Some(Harness::Agy {
                    no_statusline,
                    no_pixel,
                }),
            ..
        } => {
            let r = hippo::connect::agy::connect(!*no_statusline, !*no_pixel)?;
            out.done(json!(r), || portable_connected("agy", &r));
            Ok(())
        }
        Cmd::Disconnect {
            harness: Harness::Agy { .. },
        } => {
            let r = hippo::connect::agy::disconnect()?;
            out.done(json!(r), || portable_disconnected("agy", &r));
            Ok(())
        }
        Cmd::Connect {
            harness:
                Some(Harness::Opencode {
                    no_statusline,
                    no_pixel,
                }),
            ..
        } => {
            let r = hippo::connect::opencode::connect(!*no_statusline, !*no_pixel)?;
            out.done(json!(r), || portable_connected("opencode", &r));
            Ok(())
        }
        Cmd::Disconnect {
            harness: Harness::Opencode { .. },
        } => {
            let r = hippo::connect::opencode::disconnect()?;
            out.done(json!(r), || portable_disconnected("opencode", &r));
            Ok(())
        }
        Cmd::Connect {
            harness:
                Some(Harness::Codex {
                    no_statusline,
                    no_pixel,
                }),
            ..
        } => {
            let r = hippo::connect::codex::connect(!*no_statusline, !*no_pixel)?;
            out.done(json!(r), || portable_connected("codex", &r));
            Ok(())
        }
        Cmd::Disconnect {
            harness: Harness::Codex { .. },
        } => {
            let r = hippo::connect::codex::disconnect()?;
            out.done(json!(r), || portable_disconnected("codex", &r));
            Ok(())
        }
        Cmd::Buddy { name, color } => {
            let mut gc = GlobalConfig::load()?;
            if let Some(n) = name {
                gc.buddy.name = (!n.is_empty()).then(|| n.clone());
            }
            if let Some(c) = color {
                let c = c.to_lowercase();
                if !["lavender", "pink", "gray", "grey", "blue"].contains(&c.as_str()) {
                    bail!("color must be one of: lavender, pink, gray, blue");
                }
                gc.buddy.color = Some(c);
            }
            if name.is_some() || color.is_some() {
                gc.save()?;
            }
            let shade = gc.buddy.color.clone().unwrap_or_else(|| "lavender".into());
            out.done(json!({"name": gc.buddy.name, "color": shade}), || {
                format!(
                    "{}\n\n  name   {}\n  color  {shade}\n\n  Show it in Claude Code: \"statusLine\": {{\"type\": \"command\", \"command\": \"HIPPO_PIXEL=1 hippo statusline\", \"refreshInterval\": 1}}",
                    hippo::statusline::sheet(&shade, ui::color()),
                    gc.buddy.name.clone().unwrap_or_else(|| "hippo (set one with --name)".into())
                )
            });
            Ok(())
        }
        Cmd::Log { n, by } => {
            let v = open_vault(cli)?;
            let entries: Vec<Value> = match by {
                None => hippo::log::tail(&v.root, *n),
                Some(a) => {
                    let all = hippo::log::tail(&v.root, usize::MAX);
                    let mine: Vec<Value> = all
                        .into_iter()
                        .filter(|e| e["via"].as_str().is_some_and(|v| v.contains(a.as_str())))
                        .collect();
                    mine[mine.len().saturating_sub(*n)..].to_vec()
                }
            };
            out.done(json!({"entries": entries}), || {
                entries
                    .iter()
                    .map(|e| {
                        let at = e["at"]
                            .as_str()
                            .unwrap_or("")
                            .get(..19)
                            .unwrap_or("")
                            .replace('T', " ");
                        let action = e["action"].as_str().unwrap_or("?");
                        let mut rest: Vec<String> = e
                            .as_object()
                            .map(|o| {
                                o.iter()
                                    .filter(|(k, _)| !matches!(k.as_str(), "at" | "action"))
                                    .map(|(k, v)| {
                                        format!(
                                            "{k}={}",
                                            v.as_str().map(str::to_string).unwrap_or(v.to_string())
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        rest.sort();
                        format!("{}  {:<15} {}\n", dim(&at), bold(action), rest.join("  "))
                    })
                    .collect()
            });
            Ok(())
        }
        Cmd::Trigger { name, patterns } => {
            let v = open_vault(cli)?;
            let mut m = v
                .read_memory(name)
                .ok()
                .filter(|m| out.sees(m))
                .with_context(|| format!("no memory named `{name}`"))?;
            let triggers = hippo::trigger::join(patterns)?;
            if triggers.is_empty() {
                m.extra.remove(hippo::trigger::KEY);
            } else {
                m.extra.insert(hippo::trigger::KEY.into(), triggers.clone());
            }
            v.remember_by(&m, out.writer().as_deref())?;
            out.done(json!({"name": m.name, "triggers": triggers}), || {
                if triggers.is_empty() {
                    format!("{} {} is no longer pushed to agents", green("✓"), m.name)
                } else {
                    format!("{} {} is pushed to agents when a tool call or prompt matches `{triggers}`\n  → Try it: `hippo match '<a command or a prompt>'`", green("✓"), m.name)
                }
            });
            Ok(())
        }
        Cmd::Scan => {
            let v = open_vault(cli)?;
            let mut findings = vec![];
            for m in v.list()? {
                for mut f in hippo::secrets::heuristic(&m.render()) {
                    f.file = Some(format!("memories/{}.md", m.name));
                    findings.push(f);
                }
            }
            let tf = hippo::secrets::trufflehog_git(&v.root, None)?;
            let tf_ran = tf.is_some();
            if tf_ran && tf.as_ref().is_some_and(|f| f.is_empty()) {
                hippo::secrets::clear_findings(&v.root)?;
            }
            findings.extend(tf.unwrap_or_default());
            out.done(json!({"findings": findings, "trufflehog": tf_ran}), || {
                let mut s = String::new();
                for f in &findings {
                    s += &format!("{} {:<22} {:<40} {}  {}\n", red("⚠"), f.kind, f.file.clone().unwrap_or_default(), f.preview, dim(&f.source));
                }
                s += &match (findings.is_empty(), tf_ran) {
                    (true, true) => format!("{} no secrets found (heuristic + trufflehog, offline)", green("✓")),
                    (true, false) => format!("{} no secrets found (heuristic; install trufflehog for a deeper scan)", green("✓")),
                    (false, _) => {
                        format!("{} finding(s). Remove them with `hippo add`/edit + `hippo save`; they stay in git history and backups until compaction.", findings.len())
                    }
                };
                s
            });
            Ok(())
        }
        Cmd::Add {
            name,
            message,
            description,
            kind,
            tags,
            visibility,
            allow_secret,
        } => {
            if !KINDS.contains(&kind.as_str()) {
                bail!("--type must be one of {}", KINDS.join(", "));
            }
            let v = open_vault(cli)?;
            let existing = v.read_memory(name).ok();
            if existing.as_ref().is_some_and(|m| !out.sees(m)) {
                bail!("the name `{name}` is taken; pick another");
            }
            let body = read_body(
                out.agent,
                message.clone(),
                existing.as_ref().map(|e| e.body.as_str()),
            )?;
            let m = Memory {
                name: name.clone(),
                description: description
                    .clone()
                    .or(existing.as_ref().map(|e| e.description.clone()))
                    .unwrap_or_default(),
                kind: kind.clone(),
                tags: if tags.is_empty() {
                    existing
                        .as_ref()
                        .map(|e| e.tags.clone())
                        .unwrap_or_default()
                } else {
                    tags.clone()
                },
                extra: existing.map(|e| e.extra).unwrap_or_default(),
                body,
            };
            let mut m = m;
            match visibility.as_deref().map(str::trim) {
                None => {}
                Some("all") => drop(m.extra.remove("visibility")),
                Some("private") => drop(m.extra.insert("visibility".into(), "private".into())),
                Some(vis) if vis == "project" || vis.starts_with("project:") => {
                    let key = match vis.strip_prefix("project:").map(str::trim) {
                        Some(k) => hippo::memory::slugify(k),
                        None => hippo::project::Scope::here(&v, &std::env::current_dir()?)
                            .keys
                            .into_iter()
                            .next()
                            .context("this folder is not part of a project\n  → `hippo project link <key>`, or pass `--visibility project:<key>`")?,
                    };
                    if !hippo::project::Registry::load(&v.root)?
                        .projects
                        .contains_key(&key)
                    {
                        bail!("no project `{key}`\n  → `hippo project link {key} <dir>` first");
                    }
                    m.extra
                        .insert("visibility".into(), format!("project:{key}"));
                }
                Some(vis) => {
                    bail!("--visibility `{vis}`: use all, private, project or project:<key>")
                }
            }
            let found = hippo::secrets::heuristic(&m.render());
            if !found.is_empty() {
                let what = hippo::secrets::describe(&found);
                if out.agent || hippo::safety::detected_agent().is_some() {
                    bail!(
                        "refused: looks like a secret ({what}); memories are sent to AI providers\n  → Remove the secret and describe where it lives instead (e.g. \"in 1Password\")"
                    );
                }
                let ok = *allow_secret
                    || (message.is_some()
                        && std::io::stdin().is_terminal()
                        && {
                            out.say(yellow(&format!("⚠️  this looks like a secret: {what}\n   Agents reading this memory will send it to AI providers.")));
                            prompt("Save anyway?", "y/N")?.eq_ignore_ascii_case("y")
                        });
                if !ok {
                    bail!(
                        "not saved: looks like a secret ({what})\n  → Remove it, or pass --allow-secret if you really mean it"
                    );
                }
            }
            let commit = v.remember_by(&m, out.writer().as_deref())?;
            let path = v.memory_path(name);
            out.done(
                json!({"path": path, "commit": commit, "changed": commit.is_some()}),
                || match &commit {
                    Some(c) => format!(
                        "{} saved {} {}",
                        green("✓"),
                        pretty_path(&path),
                        dim(&c[..8])
                    ),
                    None => "unchanged".into(),
                },
            );
            Ok(())
        }
        Cmd::Ls { kind } => {
            let v = open_vault(cli)?;
            let list: Vec<Memory> = v
                .list()?
                .into_iter()
                .filter(|m| kind.as_ref().is_none_or(|k| &m.kind == k) && out.sees(m))
                .collect();
            out.done(
                json!({"memories": list.iter().map(|m| json!({"name": m.name, "type": m.kind, "description": m.description, "tags": m.tags, "unconfirmed": m.needs_review()})).collect::<Vec<_>>()}),
                || list.iter().map(|m| format!("{:<32} {:<10} {}{}\n", bold(&m.name), dim(&m.kind), if m.needs_review() { yellow("✎ ") } else { String::new() }, m.description)).collect(),
            );
            Ok(())
        }
        Cmd::Show { name } => {
            let v = open_vault(cli)?;
            let m = v
                .read_memory(name)
                .ok()
                .filter(|m| out.sees(m))
                .with_context(|| format!("no memory named `{name}`"))?;
            out.done(
                json!({"name": m.name, "type": m.kind, "description": m.description, "tags": m.tags, "body": m.body,
                       "provenance": m.provenance(m.updated().is_none().then(|| v.last_changed(&m.name)).flatten())}),
                || m.render(),
            );
            Ok(())
        }
        Cmd::Project { cmd } => {
            use hippo::project::{Ident, Registry, Scope};
            let v = open_vault(cli)?;
            let cwd = std::env::current_dir()?;
            if let Some(ProjectCmd::Link { key, dir }) = cmd {
                if !out.sees_all() {
                    bail!(
                        "linking folders to projects changes what agents can read, so only you can do it\n  → Run it yourself in a terminal"
                    );
                }
                let id = Ident::of(
                    &dir.clone()
                        .map(|d| expand_tilde(&d.to_string_lossy()))
                        .unwrap_or(cwd),
                );
                let key = hippo::memory::slugify(key);
                v.update_registry(
                    &format!("projects: link {} to {key}", id.home().display()),
                    |reg| reg.learn(&key, &id),
                )?;
                out.done(json!({"linked": key, "dir": id.home()}), || {
                    format!("{} {} → {key}", green("✓"), pretty_path(id.home()))
                });
                return Ok(());
            }
            let here = Scope::here(&v, &cwd);
            let reg = Registry::load(&v.root)?;
            let memories = v.list()?;
            let count = |k: &str| {
                memories
                    .iter()
                    .filter(|m| m.visibility() == hippo::memory::Visibility::Project(k.into()))
                    .count()
            };
            let rows: Vec<_> = reg
                .projects
                .iter()
                .filter(|(k, _)| out.sees_all() || here.keys.contains(k))
                .collect();
            out.done(
                json!({"here": here.keys, "projects": rows.iter().map(|(k, p)| json!({"key": k, "memories": count(k), "paths": p.paths, "roots": p.roots})).collect::<Vec<_>>()}),
                || {
                    let mut t = String::new();
                    let w = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
                    for (k, p) in &rows {
                        let found = p.paths.iter().filter(|q| std::path::Path::new(q).exists()).map(|q| pretty_path(std::path::Path::new(q))).collect::<Vec<_>>();
                        let what = match (found.is_empty(), p.paths.is_empty() && p.roots.is_empty()) {
                            (_, true) => yellow("not linked to any folder — `hippo project link <key> <dir>`"),
                            (true, _) => dim("not on this machine"),
                            _ => found.join(", "),
                        };
                        let mark = if here.keys.contains(k) { green("●") } else { " ".into() };
                        t += &format!("{mark} {}{} {:>3} memories  {what}\n", bold(k), " ".repeat(w - k.len()), count(k));
                    }
                    t
                },
            );
            Ok(())
        }
        Cmd::Review => {
            let v = open_vault(cli)?;
            let pending: Vec<Pending> = v
                .pending_changes()?
                .into_iter()
                .filter(|p| out.sees_change(&v, p))
                .collect();
            let human = out.sees_all() && std::io::stdin().is_terminal();
            let mut diff = String::new();
            for p in &pending {
                let why = if p.meta.why.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", p.meta.why)
                };
                let head = format!("# {} · by {}{why}\n", p.meta.title, p.meta.by);
                diff += &if human && ui::color() {
                    bold(&head)
                } else {
                    head
                };
                diff += &v.diff_change(p, human && ui::color())?;
                diff += "\n";
            }
            // Agents can see what is waiting; only the user decides.
            if !human {
                let note = "only the user can approve: `/hippo review` in Claude Code, or `hippo review` in a terminal";
                out.done(
                    json!({"changes": pending.len(), "diff": diff, "note": note}),
                    || diff.clone(),
                );
                return Ok(());
            }
            // Memories of a project no folder matches: no session lists them.
            // (Without a root commit or an existing folder, nothing on this machine can match.)
            let reg = hippo::project::Registry::load(&v.root)?;
            let unlinked: Vec<String> = reg
                .projects
                .iter()
                .filter(|(_, p)| {
                    p.roots.is_empty() && !p.paths.iter().any(|q| std::path::Path::new(q).exists())
                })
                .map(|(k, _)| k.clone())
                .collect();
            let stranded = v.list()?.iter().filter(|m| matches!(m.visibility(), hippo::memory::Visibility::Project(k) if unlinked.contains(&k))).count();
            if stranded > 0 {
                out.say(yellow(&format!(
                    "⚠ {stranded} memories belong to projects no folder is linked to ({}), so no session lists them\n  → `hippo project link <key> <dir>`, or rescope them\n",
                    unlinked.join(", ")
                )));
            }
            if pending.is_empty() {
                out.say(format!("{} nothing to review", green("✓")));
                return Ok(());
            }
            let (n, s) = (pending.len(), if pending.len() == 1 { "" } else { "s" });
            let paged = if std::io::stdout().is_terminal() {
                page_review(&v, &diff, n).ok()
            } else {
                None
            };
            let choice = match paged {
                Some(c) => c,
                None => {
                    print!("{diff}");
                    prompt(&format!("Apply all {n} change{s}?"), "y/N")?
                        .eq_ignore_ascii_case("y")
                        .then_some(true)
                }
            };
            let answer = match choice {
                Some(true) => "apply",
                Some(false) => "undo",
                None => "later",
            };
            hippo::log::record(
                &v.root,
                "review",
                json!({"changes": n, "answer": answer, "pager": paged.is_some()}),
            );
            let (verb, failed): (&str, Vec<String>) = match choice {
                None => {
                    out.say(dim("left for later"));
                    return Ok(());
                }
                Some(yes) => (
                    if yes { "applied" } else { "undone" },
                    pending
                        .iter()
                        .filter_map(|p| {
                            if yes {
                                v.approve_change(p)
                            } else {
                                v.reject_change(p)
                            }
                            .err()
                            .map(|e| format!("{}: {e:#}", p.meta.title))
                        })
                        .collect(),
                ),
            };
            out.say(format!("{} {verb} {}", green("✓"), n - failed.len()));
            for f in failed {
                out.say(yellow(&format!("  not {verb}: {f}")));
            }
            claude_follows(&v, out);
            Ok(())
        }
        Cmd::Search { query, limit } => {
            let v = open_vault(cli)?;
            let mut idx = Index::open(&v.root)?;
            idx.refresh(&v.memories_dir())?;
            let found = idx.search(&query.join(" "), *limit * 4)?;
            let hits: Vec<_> = found
                .into_iter()
                .filter(|h| v.read_memory(&h.name).is_ok_and(|m| out.sees(&m)))
                .take(*limit)
                .collect();
            out.done(
                // Privacy mode: no snippets for agents unless enabled.
                json!({"hits": hits.iter().map(|h| {
                    let snip = !out.sees_all() && !GlobalConfig::load().is_ok_and(|g| g.search_snippets);
                    json!({"name": h.name, "description": h.description, "snippet": if snip { None } else { Some(&h.snippet) }})
                }).collect::<Vec<_>>()}),
                || {
                    if hits.is_empty() {
                        return "no matches".into();
                    }
                    hits.iter().map(|h| format!("{}  {}\n  {}\n", bold(&h.name), dim(&h.description), h.snippet.replace('\n', " "))).collect()
                },
            );
            Ok(())
        }
        Cmd::Rm { name } => {
            let v = open_vault(cli)?;
            if !v.read_memory(name).is_ok_and(|m| out.sees(&m)) {
                bail!("no memory named `{name}`");
            }
            if let Some(a) = out.writer() {
                v.request_forget(name, &a)?;
                out.done(json!({"removed": false, "pending_review": name}), || {
                    format!("{name} will be removed once the user approves (`hippo review`)")
                });
                return Ok(());
            }
            v.forget(name)?;
            out.done(json!({"removed": name}), || {
                format!(
                    "{} removed {name} (still in history: `git -C {} log -- memories/`)",
                    green("✓"),
                    pretty_path(&v.root)
                )
            });
            Ok(())
        }
        Cmd::Save { message } => {
            let v = open_vault(cli)?;
            let c = v.save(message)?;
            out.done(json!({"commit": c}), || match &c {
                Some(c) => format!("{} saved {}", green("✓"), dim(&c[..8])),
                None => "nothing to save".into(),
            });
            Ok(())
        }
        Cmd::Backup => {
            let v = open_vault(cli)?;
            let (key, remote, _) = remote_for(&v)?;
            let t = std::time::Instant::now();
            let r = backup::backup(&v, &key, &remote).await?;
            let secs = t.elapsed().as_secs_f64();
            out.done(json!({"seq": r.seq, "bytes": r.bytes, "resumed": r.resumed, "seconds": secs, "verified": true}), || match r.seq {
                Some(_) => format!("{} backup uploaded and verified ({} bytes, {secs:.1}s)", green("✓"), r.bytes),
                None if r.resumed => format!("{} resumed and verified the interrupted backup", green("✓")),
                None => format!("{} already backed up", green("✓")),
            });
            Ok(())
        }
        Cmd::Sync => {
            let v = open_vault(cli)?;
            let (key, remote, _) = remote_for(&v)?;
            let r = backup::sync(&v, &key, &remote).await?;
            let b = if r.conflicts.is_empty() {
                Some(backup::backup(&v, &key, &remote).await?)
            } else {
                None
            };
            out.done(
                json!({
                    "fetched": r.fetched.iter().map(|(d, n)| json!({"device": d, "bundles": n})).collect::<Vec<_>>(),
                    "merged": r.merged, "conflicts": r.conflicts, "merge_trace": r.trace,
                    "backup_seq": b.as_ref().and_then(|b| b.seq),
                }),
                || {
                    let mut s = String::new();
                    for (d, n) in &r.fetched {
                        s += &format!("{} fetched {n} backup(s) from device {d}\n", green("↓"));
                    }
                    for d in &r.merged {
                        s += &format!("{} merged changes from device {d}\n", green("✓"));
                    }
                    if !r.conflicts.is_empty() {
                        s += &format!(
                            "{} conflicts in: {}\n  Edit those files (keep the right lines, drop the <<<<<<< ======= >>>>>>> markers), then `hippo save`.\n",
                            red("⚠"),
                            r.conflicts.join(", ")
                        );
                        if let Some(t) = &r.trace {
                            s += &format!("  Pre-merge diff kept at {}\n", pretty_path(t));
                        }
                    }
                    if b.as_ref().is_some_and(|b| b.seq.is_some()) {
                        s += &format!("{} backup verified\n", green("✓"));
                    }
                    if s.is_empty() {
                        s = format!("{} up to date", green("✓"));
                    }
                    s
                },
            );
            Ok(())
        }
        Cmd::Restore {
            from,
            to,
            vault_id,
            device,
        } => {
            let rc = RemoteConfig::parse(from)?;
            let key = Key::load(&config::key_path())
                .context("restoring needs your vault key at ~/.hippo/key.txt (or set HIPPO_KEY)\n  → Copy it from your password manager / paper backup first")?;
            let dest = to
                .clone()
                .or(cli.vault.clone())
                .unwrap_or_else(config::default_vault_path);
            let remote = Remote::open(&rc)?;
            let r = backup::restore(
                &remote,
                &rc,
                &key,
                &dest,
                RestoreOptions {
                    vault_id: vault_id.clone(),
                    device: device.clone(),
                },
            )
            .await?;
            let mut gc = GlobalConfig::load()?;
            if gc.default_vault.is_none() {
                gc.default_vault = Some(dest.clone());
                gc.save()?;
            }
            let n = r.vault.list()?.len();
            out.done(json!({"vault": dest, "memories": n, "bundles": r.bundles, "from_device": r.from_device}), || {
                format!(
                    "{} restored {n} memories from {} backup(s) of device {} into {}\n  This machine is a new device; its first `hippo backup` uploads a full checkpoint.",
                    green("✓"),
                    r.bundles,
                    r.from_device,
                    pretty_path(&dest)
                )
            });
            Ok(())
        }
        Cmd::Remote { cmd } => {
            let mut v = open_vault(cli)?;
            match cmd {
                RemoteCmd::Show => {
                    let r = v.config.remote.as_ref().map(|r| r.display());
                    out.done(json!({"remote": r}), || {
                        r.clone().unwrap_or_else(|| "not configured".into())
                    });
                }
                RemoteCmd::Set { target } => {
                    let rc = setup_remote(out, target).await?;
                    v.config.remote = Some(rc.clone());
                    v.config.save(&v.root)?;
                    out.done(json!({"remote": rc.display()}), || {
                        format!(
                            "{} backups go to {}  → run `hippo backup`",
                            green("✓"),
                            rc.display()
                        )
                    });
                }
            }
            Ok(())
        }
        Cmd::Key { reveal } => {
            let kp = config::key_path();
            let key = Key::load(&kp)?;
            if *reveal {
                hippo::safety::require_human(
                    "hippo key --reveal",
                    "prints your secret key",
                    "reveal",
                )?;
                print!("{}", std::fs::read_to_string(&kp)?);
                return Ok(());
            }
            out.done(
                json!({"key_file": kp, "public_key": key.recipient()}),
                || {
                    format!(
                        "key file    {}\npublic key  {}\n\n{}",
                        pretty_path(&kp),
                        key.recipient(),
                        yellow(ui::KEY_DISCLAIMER)
                    )
                },
            );
            Ok(())
        }
        Cmd::Import {
            source: ImportSource::ClaudeCode { from, dry_run },
        } => {
            let v = open_vault(cli)?;
            let from = from
                .clone()
                .unwrap_or_else(hippo::import::default_claude_dir);
            let r = import_claude(&v, &from, *dry_run, out.writer().as_deref()).await?;
            out.done(json!(r), || {
                let mut s = String::new();
                for p in r
                    .memories
                    .iter()
                    .filter(|p| p.status != hippo::import::Status::Unchanged)
                {
                    let st = match p.status {
                        hippo::import::Status::New => "new",
                        hippo::import::Status::Secret => "secret?",
                        _ => "updated",
                    };
                    s += &format!(
                        "  {:<8} {:<44} {:<9} {}{}\n",
                        st,
                        p.name,
                        p.kind,
                        p.project,
                        if p.renamed {
                            "  (renamed: name collision)"
                        } else {
                            ""
                        }
                    );
                }
                let verb = if *dry_run { "would import" } else { "imported" };
                s += &format!(
                    "{} {verb}: {} new, {} updated, {} already in hippo{}{}",
                    if *dry_run { dim("…") } else { green("✓") },
                    r.new,
                    r.updated,
                    r.unchanged,
                    if r.secret > 0 {
                        format!(
                            ", {} left out (they look like they hold a secret)",
                            r.secret
                        )
                    } else {
                        String::new()
                    },
                    r.backup_seq
                        .map(|_| " · backup verified".to_string())
                        .unwrap_or_default()
                );
                s
            });
            Ok(())
        }
        Cmd::Login { device } => {
            if out.agent {
                bail!(
                    "signing in needs you at a browser\n  → Run `hippo login` yourself in a terminal"
                );
            }
            let user = login(out, *device || !hippo::auth::can_open_browser()).await?;
            out.done(json!({"user": user}), String::new);
            Ok(())
        }
        Cmd::Logout => {
            let removed = hippo::auth::logout()?;
            out.done(json!({"removed": removed}), || {
                if removed {
                    format!("{} signed out of hippo", green("✓"))
                } else {
                    "not signed in via hippo".into()
                }
            });
            Ok(())
        }
        Cmd::Update => {
            let exe = std::env::current_exe()?.canonicalize()?;
            let dir = exe.parent().context("cannot locate the hippo binary")?;
            let fetch = "curl -fsSL https://github.com/McPatate/hippo/releases/latest/download/install.sh | sh";
            let ok = std::process::Command::new("sh")
                .args(["-c", fetch])
                .env("HIPPO_INSTALL_DIR", dir)
                .status()?
                .success();
            if !ok {
                bail!(
                    "update failed\n  → Retry, or reinstall: cargo install --git https://github.com/McPatate/hippo"
                );
            }
            Ok(())
        }
        Cmd::Mcp => {
            let p = vault_path(cli)?;
            Vault::open(&p)?;
            hippo::mcp::serve(p, config::key_path()).await
        }
        Cmd::Compact { prune } => {
            let v = open_vault(cli)?;
            let (_, remote, rc) = remote_for(&v)?;
            if *prune {
                hippo::safety::require_human(
                    "hippo compact --prune",
                    "permanently deletes backup data",
                    &v.config.vault_id,
                )?;
                bail!("pruning is not implemented yet — nothing was deleted");
            }
            let chains = backup::list_bundles(&remote, &v.config.vault_id).await?;
            let objects = remote
                .list(&backup::vault_prefix(&v.config.vault_id))
                .await?;
            let total: u64 = objects.iter().map(|e| e.size).sum();
            out.done(
                json!({"objects": objects.len(), "bytes": total, "devices": chains.iter().map(|(d, c)| json!({"device": d, "bundles": c.len(), "this": d == &v.config.device_id})).collect::<Vec<_>>()}),
                || {
                    let mut s = format!("{} objects, {total} bytes in {}\n", objects.len(), rc.display());
                    for (d, c) in &chains {
                        s += &format!("  device {d}: {} bundle(s){}\n", c.len(), if *d == v.config.device_id { " (this device)" } else { "" });
                    }
                    s
                },
            );
            Ok(())
        }
    }
}

/// HEAD of a vault that backs up, for commands that don't back up themselves.
fn backed_up_head(cli: &Cli) -> Option<Option<String>> {
    if matches!(
        cli.cmd,
        Some(Cmd::Backup | Cmd::Sync | Cmd::Restore { .. } | Cmd::Mcp)
    ) {
        return None;
    }
    let v = Vault::open(&vault_path(cli).ok()?)
        .ok()
        .filter(|v| v.config.remote.is_some())?;
    Some(v.git.head_fast().ok().flatten())
}

/// Commits made by the CLI (review, import at session start…) get backed up like the MCP
/// server's, without making the command wait for the upload.
fn backup_in_background(cli: &Cli) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut c = std::process::Command::new(exe);
    if let Some(v) = &cli.vault {
        c.arg("--vault").arg(v);
    }
    c.arg("backup")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let _ = c.spawn();
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let agent = cli.agent || (!cli.human && hippo::safety::detected_agent().is_some());
    let out = Out { agent };
    let before = backed_up_head(&cli);
    let res = run(&cli, &out).await;
    if let Some(before) = before
        && backed_up_head(&cli).is_some_and(|after| after != before)
    {
        backup_in_background(&cli);
    }
    if let Err(e) = res {
        let msg = format!("{e:#}");
        if agent {
            let (error, hint) = match msg.split_once("\n  → ") {
                Some((e, h)) => (e.trim().to_string(), Some(h.trim().to_string())),
                None => (msg.clone(), None),
            };
            println!("{}", json!({"ok": false, "error": error, "hint": hint}));
        } else {
            eprintln!("{} {msg}", red("✗"));
        }
        std::process::exit(1);
    }
}
