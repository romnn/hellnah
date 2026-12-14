// hellnah for pi: an extension that asks `hellnah hook pi` about every tool call and blocks the
// call whenever hellnah fails to answer.
//
// pi has no permission system of its own, so an allow and "let the harness decide" both run the
// call, an ask shows a confirmation that blocks unless a human says yes, and a deny blocks.
//
// Install it as `~/.pi/agent/extensions/hellnah.ts` with `hellnah` on `PATH`.
// To try a policy first, set `mode = "log_only"` under `[settings.pi]` in the policy.

import { spawn } from "node:child_process"
import { homedir } from "node:os"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const HELLNAH = "hellnah"
const ARGS = ["hook", "pi"]

// How long hellnah may take before the call is blocked; pi awaits a handler without a bound.
const TIMEOUT_MS = 10_000

// How long a confirmation waits for a human; an RPC client may never answer one.
const CONFIRM_TIMEOUT_MS = 60_000

type Decision = "always_deny" | "ask_user" | "allow" | "let_harness_decide" | "defer"

interface Answer {
  decision: Decision
  reason: string
}

interface ToolCallEvent {
  toolName: string
  toolCallId: string
  input: Record<string, unknown>
}

interface ToolCallContext {
  cwd: string
  ui: { confirm(title: string, message: string, options?: { timeout?: number }): Promise<boolean> }
}

interface Pi {
  on(
    event: "tool_call",
    handler: (event: ToolCallEvent, ctx: ToolCallContext) => Promise<{ block: true; reason: string } | undefined>,
  ): void
}

const DECISIONS: readonly string[] = ["always_deny", "ask_user", "allow", "let_harness_decide", "defer"]

// Runs hellnah on one payload.
// Anything but exit status 0 with one known answer rejects.
function ask(payload: object): Promise<Answer> {
  return new Promise((succeed, fail) => {
    const child = spawn(HELLNAH, ARGS, { stdio: ["pipe", "pipe", "pipe"] })
    let stdout = ""
    let stderr = ""
    const timer = setTimeout(() => {
      child.kill("SIGKILL")
      fail(new Error(`hellnah gave no answer within ${TIMEOUT_MS / 1000} s`))
    }, TIMEOUT_MS)
    child.stdout.on("data", (chunk) => (stdout += chunk))
    child.stderr.on("data", (chunk) => (stderr += chunk))
    child.on("error", (error) => {
      clearTimeout(timer)
      fail(error)
    })
    child.on("close", (code) => {
      clearTimeout(timer)
      let answer: { decision?: unknown; reason?: unknown } | undefined
      try {
        answer = JSON.parse(stdout)
      } catch {
        answer = undefined
      }
      if (code === 0 && typeof answer?.decision === "string" && DECISIONS.includes(answer.decision)) {
        const reason = typeof answer.reason === "string" ? answer.reason : `hellnah: ${answer.decision}`
        succeed({ decision: answer.decision as Decision, reason })
      } else {
        fail(new Error(stderr.trim() || `hellnah exited with status ${code} and no answer`))
      }
    })
    // hellnah may exit before it reads all of stdin; its exit status still decides.
    child.stdin.on("error", () => {})
    child.stdin.end(JSON.stringify(payload))
  })
}

// Resolves a tool's path as pi does before the tool acts on it, in `resolveToCwd` of pi's
// `core/tools/path-utils`, so hellnah decides about the file pi opens.
function resolvePath(path: string, cwd: string): string {
  let normalized = path.replace(/[  -   　]/g, " ")
  if (normalized.startsWith("@")) {
    normalized = normalized.slice(1)
  }
  if (normalized === "~") {
    normalized = homedir()
  } else if (normalized.startsWith("~/")) {
    normalized = join(homedir(), normalized.slice(2))
  }
  if (normalized.startsWith("file://")) {
    normalized = fileURLToPath(normalized)
  }
  return resolve(cwd, normalized)
}

export default function (pi: Pi) {
  pi.on("tool_call", async (event, ctx) => {
    let answer: Answer
    try {
      const input = { ...event.input }
      // An MCP tool gets its arguments as the model wrote them, which no path rule reads.
      if (typeof input.path === "string" && !event.toolName.startsWith("mcp__")) {
        input.path = resolvePath(input.path, ctx.cwd)
      }
      answer = await ask({
        tool: event.toolName,
        input,
        cwd: ctx.cwd,
        workspace: [ctx.cwd],
        id: event.toolCallId,
      })
    } catch (error) {
      return { block: true, reason: `hellnah blocked this call: ${(error as Error).message}` }
    }
    if (answer.decision === "always_deny") {
      return { block: true, reason: answer.reason }
    }
    if (answer.decision === "ask_user") {
      // Without a UI, confirm answers false at once; a timeout answers false too.
      const approved = await ctx.ui.confirm("hellnah", answer.reason, { timeout: CONFIRM_TIMEOUT_MS })
      if (approved !== true) {
        return { block: true, reason: `${answer.reason} A human did not approve it.` }
      }
    }
    return undefined
  })
}
