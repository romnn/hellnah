// Probe extension for pi: logs each tool_call and acts on the mode in
// $PROBE_DIR/mode.pi, so one extension covers every probe.
import { appendFileSync, readFileSync } from "node:fs"
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

const dir = process.env.PROBE_DIR ?? "/mnt/ssd2/cargo-targets/harness-probes"

function log(kind: string, data: unknown): void {
  appendFileSync(`${dir}/payloads.log`, `${new Date().toISOString()}\tpi\t${kind}\t${JSON.stringify(data)}\n`)
}

function mode(): string {
  try {
    return readFileSync(`${dir}/mode.pi`, "utf8").trim()
  } catch {
    return "none"
  }
}

export default function (pi: ExtensionAPI) {
  if (mode() === "load-throw") throw new Error("probe extension failed to load")
  pi.on("tool_call", async (event, ctx) => {
    const m = mode()
    log("tool_call", { mode: m, toolName: event.toolName, input: event.input, cwd: ctx.cwd, ctxMode: ctx.mode, hasUI: ctx.hasUI })
    if (m === "block") return { block: true, reason: "probe block" }
    if (m === "throw") throw new Error("probe extension failed")
    if (m === "confirm" || m === "confirm-timeout") {
      const options = m === "confirm-timeout" ? { timeout: 3000 } : undefined
      const ok = await ctx.ui.confirm("Probe", `Allow ${event.toolName}?`, options)
      log("confirm", { ok })
      // Anything but an explicit yes blocks: cancel, timeout and no UI included.
      if (ok !== true) return { block: true, reason: "probe: not confirmed" }
    }
    return undefined
  })
}
