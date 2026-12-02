// Managed by `hippo connect pi`; `hippo disconnect pi` removes this file.
// Dependency-free: pi supplies the extension API and Node's built-ins.
import { execFile, execFileSync } from "node:child_process";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const HIPPO = __HIPPO_EXE__;
// pi gives the model no server instructions for tools it declares directly.
const INSTRUCTIONS = __HIPPO_INSTRUCTIONS__;
// The pixel buddy, or one plain line in the footer (`hippo connect pi --no-pixel`).
const PIXEL = __HIPPO_PIXEL__;
let index = "";

function run(args: string[], ctx: any, hook: object = {}): string {
  try {
    return execFileSync(HIPPO, args, {
      cwd: ctx.cwd,
      input: JSON.stringify({ cwd: ctx.cwd, harness: "pi", session_id: ctx.sessionManager?.getSessionId?.(), ...hook }),
      encoding: "utf8",
      timeout: 10_000,
      maxBuffer: 1024 * 1024,
      env: { ...process.env, NO_COLOR: "1", AI_AGENT: "pi" },
      stdio: ["pipe", "pipe", "pipe"],
    }).trim();
  } catch {
    return "";
  }
}

function updateStatus(ctx: any) {
  if (!PIXEL && ctx.hasUI) ctx.ui.setStatus("hippo", run(["statusline"], ctx) || "🦛 hippo");
}

// The buddy lives in a widget below the editor (the footer holds one line, the hippo needs three),
// redrawn every second without blocking pi.
let timer: ReturnType<typeof setInterval> | undefined;
let shown = "";

function drawBuddy(ctx: any) {
  const child = execFile(HIPPO, ["statusline"], { cwd: ctx.cwd, timeout: 5_000, env: { ...process.env, HIPPO_PIXEL: "1", AI_AGENT: "pi" } }, (error, stdout) => {
    const text = error ? "" : stdout.trimEnd();
    if (!text || text === shown) return;
    shown = text;
    ctx.ui.setWidget("hippo", text.split("\n"), { placement: "belowEditor" });
  });
  child.stdin?.end(JSON.stringify({ cwd: ctx.cwd }));
}

function startBuddy(ctx: any) {
  stopBuddy();
  if (!PIXEL || !ctx.hasUI) return;
  drawBuddy(ctx);
  timer = setInterval(() => drawBuddy(ctx), 1_000);
  timer.unref?.();
}

function stopBuddy() {
  if (timer) clearInterval(timer);
  timer = undefined;
  shown = "";
}

export default function (pi: ExtensionAPI) {
  pi.on("session_start", async (event, ctx) => {
    index = run(["context"], ctx, { source: event.reason });
    startBuddy(ctx);
    updateStatus(ctx);
  });

  pi.on("session_compact", async (_event, ctx) => {
    index = run(["context"], ctx, { source: "compact" });
  });

  // A prompt section, not a message: pi patches it when the index changes and it survives compaction.
  // Memories the prompt brings up come as a hidden message next to it.
  pi.on("before_agent_start", (event, ctx) => {
    event.systemPromptOptions.sections.hippo = [INSTRUCTIONS, index].filter(Boolean).join("\n\n");
    if (event.messageType !== "user") return;
    const content = run(["match"], ctx, { prompt: event.prompt });
    if (content) return { message: { customType: "hippo", content, display: false } };
  });

  // Memories whose triggers match a tool call reach the model with that tool's result.
  pi.on("tool_result", (event, ctx) => {
    const text = run(["match"], ctx, { tool_name: event.toolName, tool_input: event.input });
    if (text) return { content: [...event.content, { type: "text", text }], structuredContent: event.structuredContent };
  });

  pi.on("agent_settled", async (_event, ctx) => {
    updateStatus(ctx);
  });

  pi.on("session_shutdown", () => stopBuddy());
}
