// Checks for gateway and peer responses at the trust boundary, small enough for the first chunk.
// A wrong required field fails the query; an optional field sent as null reads as absent.
export type Fields = Record<string, unknown>

function invalid(path: string): never {
  throw new Error(`unexpected ${path} in gateway response`)
}

export function object(value: unknown, path: string): Fields {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Fields) : invalid(path)
}

export function array(value: unknown, path: string): unknown[] {
  return Array.isArray(value) ? value : invalid(path)
}

export function string(value: unknown, path: string): string {
  return typeof value === "string" ? value : invalid(path)
}

export function number(value: unknown, path: string): number {
  return typeof value === "number" ? value : invalid(path)
}

export function boolean(value: unknown, path: string): boolean {
  return typeof value === "boolean" ? value : invalid(path)
}

export function optional<T>(value: unknown, path: string, read: (value: unknown, path: string) => T): T | undefined {
  return value === undefined || value === null ? undefined : read(value, path)
}

export function stringList(value: unknown, path: string): string[] {
  return value == null ? [] : array(value, path).map((item, index) => string(item, `${path}[${index}]`))
}


const appStates = new Set(['preparing', 'starting', 'running', 'stopping', 'stopped', 'failed'])
const packSources = new Set(['folded', 'repo', 'snapshot'])

export type AppState = 'preparing' | 'starting' | 'running' | 'stopping' | 'stopped' | 'failed'
export type ParsedAppInstance = {
  run_id?: string
  state: AppState
  port?: number
  url?: string
  started_at?: number
  ended_at?: number
  exit_code?: number
  error_code?: string
  trace_id?: string
  directory?: string
  branch?: string
  own?: boolean
}

export type ParsedProjectApp = { name: string; run?: string; prepare?: string[]; cwd?: string; url_path?: string; port?: number; git_identity?: string; env?: Record<string, string>; instance?: ParsedAppInstance; instances?: ParsedAppInstance[] }
export type ParsedProjectEnv = { name: string; secret?: boolean; optional?: boolean; bound?: boolean; value?: string }
export type ParsedProjectApps = { source?: 'folded' | 'repo' | 'snapshot'; apps: ParsedProjectApp[]; env: ParsedProjectEnv[] }

export function readAppInstance(raw: unknown, path: string): ParsedAppInstance {
  const row = object(raw, path)
  const state = string(row.state, `${path}.state`)
  if (!appStates.has(state)) invalid(`${path}.state`)
  const typed = state as AppState
  return {
    state: typed,
    run_id: optional(row.run_id, `${path}.run_id`, string),
    port: optional(row.port, `${path}.port`, number),
    url: optional(row.url, `${path}.url`, string),
    started_at: optional(row.started_at, `${path}.started_at`, number),
    ended_at: optional(row.ended_at, `${path}.ended_at`, number),
    exit_code: optional(row.exit_code, `${path}.exit_code`, number),
    error_code: optional(row.error_code, `${path}.error_code`, string),
    trace_id: optional(row.trace_id, `${path}.trace_id`, string),
    directory: optional(row.directory, `${path}.directory`, string),
    branch: optional(row.branch, `${path}.branch`, string),
    own: optional(row.own, `${path}.own`, boolean),
  }
}

function readAppSpec(row: Fields, path: string): ParsedProjectApp {
  const name = string(row.name, `${path}.name`)
  const envRaw = optional(row.env, `${path}.env`, object)
  const env = envRaw
    ? Object.fromEntries(Object.entries(envRaw).map(([key, value]) => [key, string(value, `${path}.env.${key}`)]))
    : undefined
  return {
    name,
    run: optional(row.run, `${path}.run`, string),
    prepare: optional(row.prepare, `${path}.prepare`, (v, p) => array(v, p).map((line, i) => string(line, `${p}[${i}]`))),
    cwd: optional(row.cwd, `${path}.cwd`, string),
    url_path: optional(row.url_path, `${path}.url_path`, string),
    port: optional(row.port, `${path}.port`, number),
    env,
    git_identity: optional(row.git_identity, `${path}.git_identity`, string),
    instance: optional(row.instance, `${path}.instance`, (raw, p) => readAppInstance(raw, p)),
    instances: optional(row.instances, `${path}.instances`, (raw, p) => array(raw, p).map((item, i) => readAppInstance(item, `${p}[${i}]`))),
  }
}

export function readProjectEnv(raw: unknown, path: string): ParsedProjectEnv {
  const row = object(raw, path)
  return {
    name: string(row.name, `${path}.name`),
    secret: optional(row.secret, `${path}.secret`, boolean),
    optional: optional(row.optional, `${path}.optional`, boolean),
    bound: optional(row.bound, `${path}.bound`, boolean),
    value: optional(row.value, `${path}.value`, string),
  }
}

export function readProjectApps(raw: unknown): ParsedProjectApps {
  const body = object(raw, 'apps')
  const source = optional(body.source, 'apps.source', string)
  if (source !== undefined && !packSources.has(source)) invalid('apps.source')
  return {
    source: source as ParsedProjectApps['source'],
    apps: array(body.apps, 'apps.apps').map((item, index) => readAppSpec(object(item, `apps.apps[${index}]`), `apps.apps[${index}]`)),
    env: array(body.env, 'apps.env').map((item, index) => readProjectEnv(item, `apps.env[${index}]`)),
  }
}

export function readAppLogs(raw: unknown): { text: string; truncated?: boolean } {
  const body = object(raw, 'logs')
  return {
    text: string(body.text, 'logs.text'),
    truncated: optional(body.truncated, 'logs.truncated', boolean),
  }
}
