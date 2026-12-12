// Probe plugin for OpenCode V2: logs what each hook sees and acts on the mode
// in $PROBE_DIR/mode.opencode, so one plugin covers every probe.
import { appendFileSync, readFileSync } from "node:fs"

const dir = process.env.PROBE_DIR ?? "/mnt/ssd2/cargo-targets/harness-probes"

function log(kind: string, data: unknown): void {
  appendFileSync(`${dir}/payloads.log`, `${new Date().toISOString()}\topencode\t${kind}\t${JSON.stringify(data)}\n`)
}

function mode(): string {
  try {
    return readFileSync(`${dir}/mode.opencode`, "utf8").trim()
  } catch {
    return "none"
  }
}

export default {
  id: "hellnah-probe",
  async setup(ctx: any) {
    log("setup", { location: ctx.location?.directory })
    if (mode() === "ctx-keys") {
      const shape = (o: any) => (o && typeof o === "object" ? Object.keys(o) : typeof o)
      log("ctx", Object.fromEntries(Object.keys(ctx).map((k) => [k, shape(ctx[k])])))
      await ctx.tool.hook("execute.before", async () => {
        const trim = (v: any) => JSON.stringify(v, (k, x) => (k === "description" || k === "input" || k === "output" ? undefined : x)).slice(0, 3000)
        log("mcp.list", trim(await ctx.mcp.list()))
        log("tool.list", trim(await ctx.tool.list()))
      })
    }
    if (mode() === "setup-throw") throw new Error("probe plugin failed to load")
    await ctx.permission.hook("evaluate", (event: any) => {
      log("permission.evaluate", event)
      const m = mode()
      if (m === "perm-allow") event.effect = "allow"
      if (m === "perm-ask") {
        event.effect = "ask"
        event.message = "probe ask"
      }
      if (m === "perm-deny") {
        event.effect = "deny"
        event.message = "probe deny"
      }
      if (m === "perm-throw") throw new Error("probe permission hook failed")
    })
    await ctx.shell.hook("create.before", (event: any) => {
      // Only the names of the environment variables, so the log holds no secrets.
      log("shell.create.before", { ...event, env: Object.keys(event.env ?? {}).sort() })
      if (mode() === "shell-throw") throw new Error("probe shell hook failed")
    })
    await ctx.tool.hook("execute.before", (event: any) => {
      log("tool.execute.before", event)
      const m = mode()
      if (m === "tool-throw" || m === `tool-throw:${event.tool}`) throw new Error("probe tool hook failed")
    })
  },
}
