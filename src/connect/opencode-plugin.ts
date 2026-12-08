// Managed by `hippo connect opencode`; `hippo disconnect opencode` removes this file.
// Dependency-free: OpenCode supplies the plugin API and Node's built-ins.
import { Plugin } from "@opencode/plugin"
import { execFileSync } from "node:child_process"

const HIPPO = __HIPPO_EXE__
const INSTRUCTIONS = __HIPPO_INSTRUCTIONS__

export default Plugin.define({
  id: "hippo",
  async setup(ctx) {
    const cwd = ctx.location.directory
    // OpenCode's session ids start with the time: their end tells sessions apart.
    const run = (args: string[], sessionID: string, hook: object = {}): string => {
      try {
        return execFileSync(HIPPO, args, {
          cwd,
          input: JSON.stringify({ cwd, harness: "opencode", session_id: sessionID.slice(-12), ...hook }),
          encoding: "utf8",
          timeout: 10_000,
          maxBuffer: 1024 * 1024,
          env: { ...process.env, NO_COLOR: "1", AI_AGENT: "opencode" },
          stdio: ["pipe", "pipe", "pipe"],
        }).trim()
      } catch {
        return ""
      }
    }
    // Session instructions: they stay with the session, through compaction too.
    const tell = (sessionID: string, key: string, value: string) =>
      ctx.session.instructions.entry.put({ sessionID, key, value }).catch(() => {})

    await ctx.mcp.transform((editor) => {
      if (!editor.get("hippo")) editor.set("hippo", { type: "local", command: [HIPPO, "mcp"] })
    })

    await ctx.command.transform((editor) => {
      editor.add({
        name: "hippo",
        description: "Review pending memory changes and tidy your hippo memory",
        execute: async ({ sessionID, prompt, delivery }) => {
          const what = prompt.text.trim() || "review"
          await ctx.session.prompt({ ...prompt, sessionID, text: `Load the \`hippo\` skill and follow it: ${what}`, delivery })
        },
      })
    })

    // The server forgets this when it restarts: the session then gets a fresh index.
    const indexed = new Set<string>()
    let pushes = 0
    await ctx.session.hook("prompt", async (event) => {
      const id = event.sessionID
      if (!indexed.has(id)) {
        indexed.add(id)
        const index = run(["context"], id, { source: "startup" })
        await tell(id, "hippo", [INSTRUCTIONS, index].filter(Boolean).join("\n\n"))
      }
      const text = run(["match"], id, { prompt: event.prompt.text })
      if (text) await tell(id, `hippo-${Date.now()}-${pushes++}`, text)
    })

    // Memories whose triggers match a tool call reach the model with that tool's result.
    await ctx.tool.hook("execute.after", (event) => {
      if (event.status !== "completed") return
      // hippo's own tools bring nothing up (MCP tools are called as code inside `execute`).
      if (event.tool === "execute" && /tools(\.hippo\b|\["hippo"\])/.test(String(event.input?.code ?? ""))) return
      const text = run(["match"], event.sessionID, { tool_name: event.tool, tool_input: event.input })
      if (text) event.result = { ...event.result, content: [...(event.result.content ?? []), { type: "text", text }] }
    })
  },
})
