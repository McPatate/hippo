# 🦛 hippo

Your AI memory as plain files you own, encrypted locally and backed up to a Hugging Face bucket, so every agent can use it and none can keep it.

```sh
curl -fsSL https://github.com/McPatate/hippo/releases/latest/download/install.sh | sh
hippo init    # vault + key + private HF bucket + verified backup, connects installed agents,
              # and imports Claude Code memories
```
Prebuilt for macOS/Linux; `hippo update` upgrades. From source: `cargo install --git https://github.com/McPatate/hippo`.
On a new machine, `hippo init` finds your vault in the bucket and restores it (put your key at `~/.hippo/key.txt` first).

## Why hippo?

There are plenty of memory tools for AI agents. hippo is built around one promise: **your memory belongs to you**, and you can always get it back.

- **Plain files you own.** Memories are Markdown in a folder on your machine. The search index is rebuilt from them at any time.
- **Encrypted before it leaves your machine,** into storage you control (a Hugging Face Storage Bucket). The provider sees ciphertext, not memories.
- **Verified checkpoints.** A backup only counts once it has been read back and checked. hippo always shows whether your latest changes are local, uploaded, or verified recoverable.
- **Recover without hippo.** Backups are standard age-encrypted git bundles: `hf buckets cp` + `age -d` + `git fetch` rebuilds your vault ([format](docs/format.md)).
- **Multi-device without silent data loss.** Devices merge through git. While an agent session is open, hippo pulls the other devices' changes every 30 seconds (every 5 minutes when the agent is idle) and before each write, so working on two machines at once rarely conflicts. If two devices do edit the same memory, the newer edit stays in use and the other one waits in `hippo review`: nothing is dropped and nothing is blocked.
- **You approve what agents remember.** Agent writes are drafts until you review the diff, and every memory says who wrote it and when. Ask your agent for 🧹 cleanup (the `cleanup` prompt) to merge duplicates and fix stale notes together.
- **Works with Claude Code's own memory.** Each session starts with the memory index for its project (also after a compaction), and what Claude's auto memory writes is collected into hippo as drafts. Claude's files then follow what you approve: rejected, edited and forgotten memories are updated there too.
- **Memories come to the agent.** Give a memory `triggers` (a hostname, a path, a command) and hippo hands it to the agent when a tool call or your prompt matches, once per session, instead of hoping the agent thinks of looking. Only memories you approved are pushed.
- **One memory for every project.** A session's index lists the memories of its project and the global ones; the rest stay one search away. A project says where a memory is listed, not who may read it: only `private` keeps a memory from agents.
- **Any agent, no lock-in.** Claude, ChatGPT, local models: agents are replaceable clients over MCP. Claude Code, pi, the Antigravity CLI (`agy`), OpenCode and Codex each connect with one command, index and triggers included.
- **One small binary** (plus `git`). No runtime, no dependency tree pulled at install time.

## Your key

`~/.hippo/key.txt`, separate from the vault. **Nothing backs up the key for you yet: lose it and your backups are unreadable.** Copy it into a password manager or onto paper (`hippo key --reveal`, run by you).

## Commands

| | |
|---|---|
| `hippo` / `hippo status` | local · uploaded · verified, at a glance |
| `hippo add <name> [-m …] [-t user\|feedback\|project\|reference\|note]` | save a memory (stdin / `$EDITOR` work too) |
| `hippo ls`, `show`, `search`, `rm` | browse |
| `hippo project [link <key> [dir]]` | projects that memories belong to (which sessions list them, not who may read them); recognized by git repo, so moves and clones just work |
| `hippo trigger <name> [regex…]` · `hippo match '<text>'` | push a memory to agents when a tool call or prompt matches · try what a command or prompt would bring up |
| `hippo review` | approve or reject what agents changed (their writes are drafts until you do) |
| `hippo save` | commit edits made directly to the files |
| `hippo backup` · `hippo sync` | back up · pull other devices, merge, back up |
| `hippo restore <user>/<bucket>` | new machine: rebuild from backup + key |
| `hippo login [--device]` | sign in with Hugging Face (only if `hf auth login` isn't set up) |
| `hippo key` | where your key is and how to keep it safe |
| `hippo connect claude [--no-pixel]` · `hippo disconnect claude` | MCP + memory instructions + hooks (memory index at session start, triggered memories) + status line with your hippo buddy (wraps yours) + a `/hippo` skill: `/hippo review` goes through pending changes and tidies your memory with you, decided in Claude Code; fully reversible |
| `hippo connect pi [--no-pixel]` · `hippo disconnect pi` | User-scope MCP + `AGENTS.md` + memory index on startup/compaction + triggered memories + your hippo buddy below the editor + `/skill:hippo review`; fully reversible |
| `hippo connect agy [--no-pixel]` · `hippo disconnect agy` | Antigravity CLI: one `hippo` plugin in `~/.gemini/config/plugins/` with MCP + rules + memory index at session start + triggered memories + `/hippo review`, and your hippo buddy below agy's status line (wraps yours; as of agy 1.5.26 it moves only when the agent's state changes, since agy has no refresh interval); fully reversible |
| `hippo connect opencode [--no-pixel]` · `hippo disconnect opencode` | OpenCode: one `hippo` plugin in `~/.config/opencode/plugins/` that registers the MCP server and gives each session its instructions, memory index and triggered memories, your hippo buddy in the TUI footer, and `/hippo review`; fully reversible |
| `hippo connect codex [--no-pixel]` · `hippo disconnect codex` | Codex CLI: MCP + a block in `~/.codex/AGENTS.md` + hooks in `~/.codex/hooks.json` (memory index at session start and after compaction, triggered memories) + `$hippo review` + your hippo buddy as Codex's status line (a provider selected in `config.toml`; `/statusline` switches back). Codex asks you once to trust the hooks: `/hooks` |
| `hippo connect --list` | which harnesses hippo can connect and whether each is connected (changes nothing; JSON with `--agent`) |
| `hippo import claude-code [--dry-run]` | import Claude Code memories (re-runnable, read-only on the source) |
| `hippo statusline [--wrap '<cmd>']` | `🦛 remembered prefers-rust 3s ago · ✓ backed up · 73 memories` |
| `hippo buddy [--name …] [--color …]` | meet your hippo (it lives in the status line) |
| `hippo scan` · `hippo log` | secret scan (offline) · recent actions |
| `hippo mcp` | MCP server for agents |

**Agent mode:** in an agent environment (`AI_AGENT`, `CLAUDECODE`, …) or with `--agent`, every command prints one JSON object, never prompts, and errors are `{"ok":false,"error","hint"}`. Destructive commands refuse to run from agents.
