// Managed by `hippo connect pi`; `hippo disconnect pi` removes this file.
// Dependency-free: pi supplies the extension API and Node's built-ins.
import { execFileSync } from "node:child_process";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const HIPPO = __HIPPO_EXE__;
// pi gives the model no server instructions for tools it declares directly.
const INSTRUCTIONS = __HIPPO_INSTRUCTIONS__;
let index = "";

function run(args: string[], ctx: any, source?: string): string {
  try {
    return execFileSync(HIPPO, args, {
      cwd: ctx.cwd,
      input: JSON.stringify({ cwd: ctx.cwd, harness: "pi", source, session_id: ctx.sessionManager?.getSessionId?.() }),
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
  if (!ctx.hasUI) return;
  ctx.ui.setStatus("hippo", run(["statusline"], ctx) || "🦛 hippo");
}

export default function (pi: ExtensionAPI) {
  pi.on("session_start", async (event, ctx) => {
    index = run(["context"], ctx, event.reason);
    updateStatus(ctx);
  });

  pi.on("session_compact", async (_event, ctx) => {
    index = run(["context"], ctx, "compact");
  });

  // A prompt section, not a message: pi patches it when the index changes and it survives compaction.
  pi.on("before_agent_start", (event) => {
    event.systemPromptOptions.sections.hippo = [INSTRUCTIONS, index].filter(Boolean).join("\n\n");
  });

  pi.on("agent_settled", async (_event, ctx) => {
    updateStatus(ctx);
  });
}
