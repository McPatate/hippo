// Managed by `hippo connect opencode`; `hippo disconnect opencode` removes this file.
import { Plugin } from "@opencode/plugin/tui"
import { execFile } from "node:child_process"
import { createSignal } from "solid-js"

const HIPPO = __HIPPO_EXE__

export default Plugin.define({
  id: "hippo.tui",
  setup(context) {
    const [line, setLine] = createSignal("🦛 hippo")
    // One plain line, redrawn without blocking the UI.
    const draw = () => {
      const child = execFile(
        HIPPO,
        ["statusline"],
        { timeout: 5_000, env: { ...process.env, NO_COLOR: "1", AI_AGENT: "opencode" } },
        (error, stdout) => {
          const text = error ? "" : stdout.trim()
          if (text) setLine(text)
        },
      )
      child.stdin?.end("{}")
    }
    draw()
    const timer = setInterval(draw, 2_000)
    timer.unref?.()
    const render = () => <text fg={context.theme.text.muted}>{line()}</text>
    context.ui.slot({ append: "home.footer.status", render })
    context.ui.slot({ append: "prompt.footer.status", render })
    return () => clearInterval(timer)
  },
})
