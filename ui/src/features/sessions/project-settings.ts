import { api, ApiError, LOCAL, routeMissing } from "@/lib/api"
import type { MCPServerInput, ProjectMCP } from "@/lib/api-types"

// One change to PUT /api/projects/settings. The endpoint takes a batch; here every gesture sends its own.
export type Patch = {
  remove_mcp?: string[]
  rename_mcp?: Record<string, string>
  servers?: MCPServerInput[]
  logins?: Record<string, string>
  plugin_logins?: Record<string, { module: string; url: string; credential: string }>
  mcp_enabled?: Record<string, boolean>
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

// A new credential can reach the project's machine just after the browser's OAuth callback, so a
// login change right after signing in retries a plain 404 (never a missing route) a few times.
export async function putSettings(machine: string, directory: string, patch: Patch, afterSignIn = false): Promise<unknown> {
  const body = { directory, remove_mcp: [], servers: [], logins: {}, ...patch }
  for (let attempt = 0; ; attempt++) {
    const result = await api("/api/projects/settings", { machine, method: "PUT", body, signal: AbortSignal.timeout(30_000) }).then((value) => ({ value }), (error: unknown) => ({ error }))
    if (!("error" in result)) return result.value
    const retry = afterSignIn && machine !== LOCAL && attempt < 3 && result.error instanceof ApiError && result.error.status === 404 && !routeMissing(result.error)
    if (!retry) throw result.error
    await wait(1500)
  }
}

export function loginPatch(server: ProjectMCP, url: string, credential: string): Patch {
  return server.source === "plugin" && server.module
    ? { plugin_logins: { [server.name]: { module: server.module, url, credential } } }
    : { logins: { [url]: credential } }
}
