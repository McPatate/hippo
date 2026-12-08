// Managed by `hippo connect opencode`; `hippo disconnect opencode` removes this file.
import { Plugin } from "@opencode/plugin/tui"
import { execFile } from "node:child_process"
import { createSignal, For } from "solid-js"

const HIPPO = __HIPPO_EXE__
// The pixel buddy, or one plain line (`hippo connect opencode --no-pixel`).
const PIXEL = __HIPPO_PIXEL__

type Span = { text: string; fg?: string; bg?: string; dim?: boolean }
const BASIC = ["#000000", "#cc5555", "#55aa55", "#ccaa44", "#5588cc", "#aa66cc", "#44aaaa", "#cccccc"]
const hex = (r: string, g: string, b: string) =>
  "#" + [r, g, b].map((n) => Number(n).toString(16).padStart(2, "0")).join("")

// hippo draws with ANSI colors; OpenTUI wants them as styled spans.
function spans(line: string): Span[] {
  const out: Span[] = []
  let style: Omit<Span, "text"> = {}
  for (const part of line.split(/(\x1b\[[0-9;]*m)/)) {
    const codes = part.match(/^\x1b\[([0-9;]*)m$/)?.[1].split(";")
    if (!codes) {
      if (part) out.push({ text: part, ...style })
      continue
    }
    for (let i = 0; i < codes.length; i++) {
      const code = Number(codes[i] || 0)
      if (code === 0) style = {}
      else if (code === 2) style = { ...style, dim: true }
      else if ((code === 38 || code === 48) && codes[i + 1] === "2") {
        style = { ...style, [code === 38 ? "fg" : "bg"]: hex(codes[i + 2], codes[i + 3], codes[i + 4]) }
        i += 4
      } else if (code >= 30 && code <= 37) style = { ...style, fg: BASIC[code - 30] }
    }
  }
  return out
}

export default Plugin.define({
  id: "hippo.tui",
  setup(context) {
    const [lines, setLines] = createSignal<Span[][]>([[{ text: "🦛 hippo" }]])
    let shown = ""
    // Redrawn without blocking the UI.
    const draw = () => {
      const env = { ...process.env, AI_AGENT: "opencode", ...(PIXEL ? { HIPPO_PIXEL: "1" } : { NO_COLOR: "1" }) }
      const child = execFile(HIPPO, ["statusline"], { timeout: 5_000, env }, (error, stdout) => {
        const text = error ? "" : stdout.trimEnd()
        if (!text || text === shown) return
        shown = text
        setLines(text.split("\n").map(spans))
      })
      child.stdin?.end("{}")
    }
    // The buddy's frame follows the clock's second: draw just after each one starts.
    const period = PIXEL ? 1_000 : 2_000
    let timer: ReturnType<typeof setTimeout>
    const tick = () => {
      draw()
      timer = setTimeout(tick, period - (Date.now() % period) + 20)
      timer.unref?.()
    }
    tick()
    const muted = context.theme.text.muted
    const row = (line: Span[]) => (
      <text fg={muted} wrapMode="none">
        <For each={line}>{(s) => <span style={{ fg: s.fg ?? (s.dim ? muted : undefined), bg: s.bg }}>{s.text}</span>}</For>
      </text>
    )
    if (PIXEL) {
      // Left under the prompt, before the footer's hints, never shrunk or wrapped: appended inside
      // the footer, the rows were squeezed.
      context.ui.slot({
        before: "prompt.footer",
        render: () => (
          <box flexDirection="column" flexShrink={0}>
            <For each={lines()}>{row}</For>
          </box>
        ),
      })
    } else {
      context.ui.slot({ append: "prompt.footer.status", render: () => row(lines()[0]) })
    }
    return () => clearTimeout(timer)
  },
})
