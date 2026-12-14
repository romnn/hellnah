// hellnah for OpenCode: a server plugin that asks `hellnah hook opencode` about every tool call
// and blocks the call whenever hellnah fails to answer.
//
// OpenCode has no command hook, and its hooks each see a different part of a call.
// `tool.execute.before` sees the tool and its input, while `permission.evaluate`, which alone
// can ask or allow, sees only the checks OpenCode derives from them.
// So the plugin decides in `tool.execute.before`, denies there by throwing, and applies an ask
// or allow in `permission.evaluate` to the checks of the same call.
//
// Install it as `~/.config/opencode/plugins/hellnah.ts` with `hellnah` on `PATH`.
// To try a policy first, set `mode = "log_only"` under `[settings.opencode]` in the policy.

import { spawn } from "node:child_process"
import { homedir } from "node:os"
import { join, resolve } from "node:path"

const HELLNAH = "hellnah"
const ARGS = ["hook", "opencode"]

// How long hellnah may take before the call is blocked; OpenCode does not bound a hook itself.
const TIMEOUT_MS = 10_000

// The tools whose every direct call reaches `permission.evaluate` with the call's own id, so an
// ask can be shown there, as an MCP server's tool can too.
// A shell call may have no check at all, as `cd dir` has none, so asking about a shell call, or
// any other, denies it instead.
const ASKED_BY_ID = new Set(["read", "write", "edit", "patch", "glob", "grep", "webfetch", "websearch"])

type Decision = "always_deny" | "ask_user" | "allow" | "let_harness_decide" | "defer"

interface Answer {
  decision: Decision
  reason: string
}

interface ToolEvent {
  tool: string
  // The tool as OpenCode registers it: an MCP server's tool is `name` in the server's namespace.
  info?: { name?: string; options?: { namespace?: string } }
  input: Record<string, unknown>
  sessionID: string
  messageID: string
  id: string
  codemode?: unknown
}

interface PermissionEvent {
  sessionID: string
  source?: { type: string; messageID: string; id: string }
  effect: string
  message?: string
}

interface PluginContext {
  location?: { directory?: string }
  tool: {
    hook(name: "execute.before", handler: (event: ToolEvent) => Promise<void>): Promise<void>
    hook(name: "execute.after", handler: (event: ToolEvent) => void): Promise<void>
  }
  permission: { hook(name: "evaluate", handler: (event: PermissionEvent) => void): Promise<void> }
  mcp: { list(): Promise<{ data?: { name: string }[] }> }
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

// The markers of the files a patch adds, updates, deletes or moves to, and the path after each.
const PATCH_FILE = /^(\s*\*\*\* (?:Add File|Update File|Delete File|Move to):)(.*)$/gm

// Resolves a path as OpenCode's file access does before a tool acts on it: `~` is the home
// directory, and a relative path is relative to the session's directory.
function resolvePath(path: string, directory: string): string {
  const expanded = path === "~" ? homedir() : path.startsWith("~/") ? join(homedir(), path.slice(2)) : path
  return resolve(directory, expanded)
}

// Returns a tool's input with every path it names resolved, so hellnah decides about the files
// OpenCode opens and the directory a shell command runs in.
function resolveInput(input: Record<string, unknown>, directory: string): Record<string, unknown> {
  const resolved = { ...input }
  for (const name of ["path", "workdir"]) {
    const value = resolved[name]
    if (typeof value === "string") {
      resolved[name] = resolvePath(value, directory)
    }
  }
  if (typeof resolved.patchText === "string") {
    resolved.patchText = resolved.patchText.replace(
      PATCH_FILE,
      (_, marker: string, path: string) => `${marker} ${resolvePath(path.trim(), directory)}`,
    )
  }
  return resolved
}

// Returns the server and tool of an MCP server's tool, or undefined for any other tool.
// OpenCode's own tools have namespaces too, such as `automation`, so only a namespace that is
// a configured MCP server names one; OpenCode's name for it, `<server>_<tool>`, splits more
// than one way.
// OpenCode registers a server's tools in its name with every character but letters, digits,
// `_` and `-` written as `_`, so two servers may share a namespace, which then names neither.
async function mcpTool(ctx: PluginContext, event: ToolEvent): Promise<{ server: string; tool: string } | undefined> {
  const namespace = event.info?.options?.namespace
  const tool = event.info?.name
  if (namespace === undefined || tool === undefined) {
    return undefined
  }
  const servers = ((await ctx.mcp.list()).data ?? []).filter(
    (server) => server.name.replace(/[^a-zA-Z0-9_-]/g, "_") === namespace,
  )
  return servers.length === 1 ? { server: servers[0].name, tool } : undefined
}

// Names one call exactly: tool-call ids alone may repeat across messages.
function key(sessionID: string, messageID: string, id: string): string {
  return JSON.stringify([sessionID, messageID, id])
}

export default {
  id: "hellnah",
  async setup(ctx: PluginContext) {
    const directory = ctx.location?.directory ?? ""
    // The ask or allow for each running call, kept until the call ends.
    const verdicts = new Map<string, Answer>()

    await ctx.tool.hook("execute.before", async (event) => {
      let answer: Answer
      let mcp: Awaited<ReturnType<typeof mcpTool>>
      try {
        mcp = await mcpTool(ctx, event)
        answer = await ask({
          tool: event.tool,
          // An MCP tool gets its arguments as the model wrote them, which no path rule reads.
          input: mcp ? event.input : resolveInput(event.input, directory),
          cwd: directory,
          workspace: directory ? [directory] : [],
          session: event.sessionID,
          id: event.id,
          mcp,
        })
      } catch (error) {
        throw new Error(`hellnah blocked this call: ${(error as Error).message}`)
      }
      if (answer.decision === "always_deny") {
        throw new Error(answer.reason)
      }
      // Code mode runs calls under another call's id, so only a direct call's checks match.
      const direct = event.codemode === false
      const askable = direct && (ASKED_BY_ID.has(event.tool) || mcp !== undefined)
      if (answer.decision === "ask_user" && !askable) {
        throw new Error(`${answer.reason} OpenCode cannot ask about this call, so a human must run it.`)
      }
      if (direct && (answer.decision === "ask_user" || answer.decision === "allow")) {
        verdicts.set(key(event.sessionID, event.messageID, event.id), answer)
      }
    })

    // OpenCode runs this hook when a call completes and when it fails, a refused check included.
    await ctx.tool.hook("execute.after", (event) => {
      verdicts.delete(key(event.sessionID, event.messageID, event.id))
    })

    await ctx.permission.hook("evaluate", (event) => {
      const source = event.source
      if (source?.type !== "tool" || event.effect === "deny") {
        return
      }
      const answer = verdicts.get(key(event.sessionID, source.messageID, source.id))
      if (answer?.decision === "ask_user") {
        event.effect = "ask"
        event.message = answer.reason
      } else if (answer?.decision === "allow") {
        event.effect = "allow"
      }
    })
  },
}
