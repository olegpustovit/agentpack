import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react"
import { queryOptions, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { RowSkeleton, Working } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { connectionsQuery } from "@/features/settings/connections-model"
import { Group } from "@/features/system/row"
import { LOCAL, api, errorText, routeMissing, traceOf } from "@/lib/api"
import { reconnectDelay } from "@/features/events/use-events"
import { readProjectApps } from "@/lib/validate"
import { hud, useCopied } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { cn } from "@/lib/utils"
import { meta as metaText, quiet, word } from "./galley"
import { Row } from "./project-row"

// Shapes from the apps SPEC (GET /api/projects/apps). `instance` is the copy in the checkout asked about;
// `instances` lists every checkout's copy (main and worktrees), `own` marking that same one.
export type AppState = "preparing" | "starting" | "running" | "stopping" | "stopped" | "failed"
export type AppInstance = { run_id?: string; state: AppState; port?: number; url?: string; started_at?: number; ended_at?: number; exit_code?: number; error_code?: string; trace_id?: string }
export type AppSpec = { run: string; prepare?: string[]; cwd?: string; url_path?: string; port?: number; git_identity?: string; env?: Record<string, string> }
export type AppCopy = AppInstance & { directory: string; branch?: string; own?: boolean }
export type ProjectApp = Partial<AppSpec> & { name: string; instance?: AppInstance; instances?: AppCopy[] }
export type ProjectEnv = { name: string; secret?: boolean; optional?: boolean; bound?: boolean; value?: string }
type Apps = { source?: "folded" | "repo" | "snapshot"; apps: ProjectApp[]; env: ProjectEnv[] }

export const appsQuery = (machine: string, directory: string) => queryOptions({
  queryKey: ["project-apps", machine, directory],
  queryFn: async ({ signal }): Promise<Apps> => readProjectApps(await api<unknown>("/api/projects/apps", { machine, query: { directory }, signal })) as Apps,
})

const busy = (state?: AppState) => state === "preparing" || state === "starting" || state === "stopping"
const live = (state?: AppState) => busy(state) || state === "running"
const namePattern = /^[a-z0-9][a-z0-9-]{0,62}$/
const envPattern = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/
const shortURL = (url: string) => url.replace(/^https?:\/\//, "").replace(/\/$/, "")
const path = (name: string) => encodeURIComponent(name)

type Change =
  | { kind: "start" | "stop" | "restart"; app: string; directory?: string }
  | { kind: "save"; app: ProjectApp; previous?: string }
  | { kind: "remove"; app: ProjectApp }
  | { kind: "env"; name: string; entry: { value: string } | { secret: true } | null }
  | { kind: "bind"; name: string; credential: string }

// Every change shows at once in the cached reply and rolls back if the gateway refuses it.
function useAppChanges(machine: string, machineName: string, directory: string) {
  const queryClient = useQueryClient()
  const { queryKey } = appsQuery(machine, directory)
  const refresh = () => queryClient.invalidateQueries({ queryKey })
  const send = async (change: Change, id: string): Promise<unknown> => {
    const put = (route: `/api/${string}`, body: object) => api(route, { machine, method: "PUT", body: { directory, ...body } })
    switch (change.kind) {
      case "save": {
        const { name, instance: _, instances: _copies, ...app } = change.app
        await put(`/api/projects/apps/${path(name)}`, { app })
        return change.previous && change.previous !== name ? put(`/api/projects/apps/${path(change.previous)}`, { app: null }) : undefined
      }
      case "remove": return put(`/api/projects/apps/${path(change.app.name)}`, { app: null })
      case "env": return put(`/api/projects/app-env/${path(change.name)}`, { entry: change.entry })
      case "bind": return put(`/api/projects/app-env/${path(change.name)}/binding`, { credential_id: change.credential })
      case "stop": return api(`/api/projects/apps/${path(change.app)}/stop`, { machine, body: { directory: change.directory ?? directory } })
      default: return api(`/api/projects/apps/${path(change.app)}/start`, { machine, body: { directory, ...(change.kind === "restart" ? { restart: true, request_id: id } : {}) } })
    }
  }
  const failure = (error: unknown) => routeMissing(error) ? `Update agentpack on ${machineName} to run apps.` : errorText(error)
  return useIntent({
    scope: { id: `apps:${machine}:${directory}` },
    request: send,
    apply: (change) => {
      const before = queryClient.getQueryData(queryKey)
      queryClient.setQueryData(queryKey, (data) => data && applyChange(data, change))
      return () => queryClient.setQueryData(queryKey, before)
    },
    accepted: async (_, change) => {
      await refresh()
      if (change.kind === "remove") {
        const undo = () => void send({ kind: "save", app: change.app }, "").then(refresh, (error: unknown) => hud.error(failure(error), undo, error))
        hud.success(`Removed ${change.app.name}`, undo)
      }
    },
    failed: (error, change, retry) => {
      const what = "app" in change ? typeof change.app === "string" ? change.app : change.app.name : change.name
      const verb = change.kind === "remove" || (change.kind === "env" && !change.entry) ? "remove" : change.kind === "env" || change.kind === "save" || change.kind === "bind" ? "save" : change.kind
      hud.error(`Couldn't ${verb} ${what}. ${failure(error)}`, routeMissing(error) ? undefined : retry, error)
    },
  })
}

export function applyChange(data: Apps, change: Change): Apps {
  const byName = <T extends { name: string }>(rows: T[]) => rows.sort((a, b) => a.name.localeCompare(b.name))
  switch (change.kind) {
    case "env": {
      const env = data.env.filter((row) => row.name !== change.name)
      return { ...data, env: change.entry ? byName([...env, { name: change.name, ...change.entry }]) : env }
    }
    case "bind": return { ...data, env: data.env.map((row) => row.name === change.name ? { ...row, bound: true } : row) }
    case "save": {
      const old = data.apps.find((app) => app.name === (change.previous ?? change.app.name))
      return { ...data, apps: byName([...data.apps.filter((app) => app !== old), { ...change.app, instance: old?.instance }]) }
    }
    case "remove": return { ...data, apps: data.apps.filter((app) => app.name !== change.app.name) }
  }
  const state: AppState = change.kind === "stop" ? "stopping" : change.kind === "restart" ? "starting" : "preparing"
  const patch = { state, started_at: Date.now(), url: undefined }
  const { directory } = change
  return { ...data, apps: data.apps.map((app) => app.name !== change.app ? app : directory
    ? { ...app, instances: app.instances?.map((copy) => copy.directory === directory ? { ...copy, ...patch } : copy) }
    : { ...app, instance: { ...app.instance, ...patch } }) }
}

// A copy's line: Working while busy, its failure, Running with its address, or Stopped.
function statusOf(instance: AppInstance): ReactNode {
  const { state } = instance
  return busy(state) ? <Working label={{ preparing: "Preparing", starting: "Starting", stopping: "Stopping" }[state as "preparing"]} since={instance.started_at} />
    : state === "failed" ? <span className="text-(--danger)">{failedLine(instance)}</span>
    : state === "running" ? ["Running", instance.url && shortURL(instance.url)].filter(Boolean).join(" · ")
    : "Stopped"
}

// What a failed run says on its row; the log has the rest.
export function failedLine(instance: AppInstance): string {
  const step = instance.error_code?.startsWith("prepare") ? "Prepare failed" : instance.error_code === "timeout" ? "Timed out" : instance.error_code === "port_busy" ? `Port ${instance.port ?? ""} is busy` : "Failed"
  return [step, instance.exit_code !== undefined && `exit ${instance.exit_code}`, instance.trace_id && `Trace ${instance.trace_id}`].filter(Boolean).join(" · ")
}

export function AppsGroup({ machine, machineName, directory }: { machine: string; machineName: string; directory: string }) {
  const query = useQuery(appsQuery(machine, directory))
  const change = useAppChanges(machine, machineName, directory)
  const [editing, setEditing] = useState<string>()
  const [logs, setLogs] = useState<string>()
  const apps = query.data?.apps ?? []
  const readOnly = query.data?.source === "snapshot"

  if (query.isError && routeMissing(query.error)) return <Group title="Apps"><p className={cn(metaText, "py-(--s2)")}>Needs update</p></Group>
  return (
    <Group title="Apps">
      {query.isPending && <RowSkeleton />}
      {query.isError && <FieldError>{`Couldn't load apps. ${errorText(query.error)}`} <button type="button" className={word} onClick={() => void query.refetch()}>Retry</button>{traceOf(query.error) && <> · Trace {traceOf(query.error)}</>}</FieldError>}
      {apps.map((app) => {
        if (editing === app.name) {
          return <AppForm key={app.name} app={app} taken={apps.map((row) => row.name)} onCancel={() => setEditing(undefined)}
            onSave={(next) => { change.mutate({ kind: "save", app: next, previous: app.name }); setEditing(undefined) }} />
        }
        const instance = app.instance ?? { state: "stopped" as const }
        const { state } = instance
        const on = live(state)
        const act = (kind: "start" | "stop" | "restart") => change.mutate({ kind, app: app.name })
        // Copies in other checkouts that are up; with any, this checkout's line names its branch too.
        const copies = (app.instances ?? []).filter((copy) => !copy.own && live(copy.state))
        const branch = copies.length > 0 && (app.instances?.find((copy) => copy.own)?.branch ?? "This checkout")
        const status = app.run ? <>{branch && `${branch} · `}{statusOf(instance)}</> : "Removed"
        const showing = logs === app.name
        const logsWord = instance.run_id && <button type="button" aria-pressed={showing} aria-label={`Logs of ${app.name}`} data-context-label="Logs"
          className={state === "failed" ? word : quiet} onClick={() => setLogs(showing ? undefined : app.name)}>Logs</button>
        return (
          <div key={app.name}>
            <Row title={app.name} meta={status} dim={!on && state !== "failed"}
              state={app.run && !readOnly && <button type="button" role="switch" aria-checked={on} aria-label={`Run ${app.name}`} data-context-label={on ? "Stop" : "Start"}
                className={cn(word, "min-w-(--ctl)", !on && "font-normal text-(--text2)")} onClick={() => act(on ? "stop" : "start")}>{on ? "On" : "Off"}</button>}
              action={state !== "failed" && logsWord}>
              {state === "failed" && logsWord}
              {state === "running" && instance.url && <a href={instance.url} target="_blank" rel="noreferrer" data-context-label="Open" className={word}>Open</a>}
              {app.run && !readOnly && <Menu>
                <MenuTrigger render={<RowMoreButton aria-label={`More for ${app.name}`} />} />
                <MenuContent align="end">
                  {state === "running" && <MenuItem onClick={() => act("restart")}>Restart</MenuItem>}
                  <MenuItem onClick={() => setEditing(app.name)}>Edit</MenuItem>
                  <MenuItem danger onClick={() => change.mutate({ kind: "remove", app })}>Remove</MenuItem>
                </MenuContent>
              </Menu>}
            </Row>
            {showing && <AppLogs machine={machine} directory={directory} name={app.name} runId={instance.run_id} />}
            {copies.map((copy) => {
              const key = `${app.name}@${copy.directory}`
              return (
                <div key={copy.directory}>
                  <Row title={copy.branch ?? copy.directory} meta={statusOf(copy)} dim
                    action={copy.run_id && <button type="button" aria-pressed={logs === key} aria-label={`Logs of ${app.name} on ${copy.branch}`} className={quiet}
                      onClick={() => setLogs(logs === key ? undefined : key)}>Logs</button>}>
                    {copy.state === "running" && copy.url && <a href={copy.url} target="_blank" rel="noreferrer" data-context-label="Open" className={quiet}>Open</a>}
                    {!readOnly && copy.state !== "stopping" && <button type="button" aria-label={`Stop ${app.name} on ${copy.branch}`} className={quiet}
                      onClick={() => change.mutate({ kind: "stop", app: app.name, directory: copy.directory })}>Stop</button>}
                  </Row>
                  {logs === key && <AppLogs machine={machine} directory={copy.directory} name={app.name} runId={copy.run_id} />}
                </div>
              )
            })}
          </div>
        )
      })}
      {editing === "" ? <AppForm taken={apps.map((row) => row.name)} onCancel={() => setEditing(undefined)}
        onSave={(next) => { change.mutate({ kind: "save", app: next }); setEditing(undefined) }} />
        : query.isSuccess && !readOnly && <div className="flex min-h-(--row-h-2) items-center gap-(--s4)">
          {apps.length === 0 && <span className={metaText}>No apps</span>}
          <button type="button" className={word} onClick={() => setEditing("")}>Add app</button>
        </div>}
    </Group>
  )
}

// Live output while Logs is open: follow=1 SSE appends redacted chunks after the tail.
function AppLogs({ machine, directory, name, runId }: { machine: string; directory: string; name: string; runId?: string }) {
  const [text, setText] = useState("")
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>()
  const [generation, setGeneration] = useState(0)
  const [copied, copy] = useCopied()
  const box = useRef<HTMLPreElement>(null)
  const atEnd = useRef(true)
  useEffect(() => {
    if (atEnd.current && box.current) box.current.scrollTop = box.current.scrollHeight
  }, [text])
  useEffect(() => {
    setText("")
    setLoading(true)
    setError(undefined)
    let source: EventSource | undefined
    let retry: ReturnType<typeof setTimeout> | undefined
    let idle: ReturnType<typeof setTimeout> | undefined
    let attempt = 0
    let sawLine = false
    const close = () => {
      clearTimeout(retry)
      clearTimeout(idle)
      source?.close()
      source = undefined
    }
    const open = () => {
      if (source) return
      const url = new URL(`/api/projects/apps/${path(name)}/logs`, location.origin)
      url.searchParams.set("directory", directory)
      url.searchParams.set("follow", "1")
      url.searchParams.set("max_bytes", "32768")
      if (machine && machine !== LOCAL) url.searchParams.set("node", machine)
      source = new EventSource(url)
      source.addEventListener("line", (event: MessageEvent<string>) => {
        sawLine = true
        setLoading(false)
        setError(undefined)
        setText((current) => current + event.data)
      })
      source.onopen = () => {
        attempt = 0
        idle = setTimeout(() => setLoading(false), 400)
      }
      source.onerror = () => {
        if (source?.readyState !== EventSource.CLOSED) return
        close()
        attempt += 1
        if (attempt > 4 && !sawLine) {
          setLoading(false)
          setError(new Error("Couldn't stream logs"))
          return
        }
        retry = setTimeout(open, reconnectDelay(attempt - 1))
      }
    }
    const onHide = () => {
      if (document.visibilityState === "hidden") close()
      else open()
    }
    document.addEventListener("visibilitychange", onHide)
    open()
    return () => {
      document.removeEventListener("visibilitychange", onHide)
      close()
    }
  }, [machine, directory, name, runId, generation])
  const showOutput = text || (!loading && !error)
  return (
    <section aria-label={`Logs of ${name}`} className="mb-(--s3) flex flex-col">
      {loading && !text ? <RowSkeleton /> : null}
      {error && !text ? <FieldError>{`Couldn't load logs. ${errorText(error)}`} <button type="button" className={word} onClick={() => setGeneration((n) => n + 1)}>Retry</button>{traceOf(error) && <> · Trace {traceOf(error)}</>}</FieldError> : null}
      {showOutput ? <>
          <pre ref={box} tabIndex={0} onScroll={(event) => { const el = event.currentTarget; atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24 }}
            className="max-h-[min(360px,50vh)] min-h-(--row-h-2) overflow-auto bg-(--surface) p-(--s4) font-(family-name:--mono) text-(length:--t-meta) leading-relaxed whitespace-pre-wrap wrap-anywhere">
            {text || "No output yet"}
          </pre>
          {text && <button type="button" className={cn(word, "self-end")} onClick={() => copy(text)}>{copied ? "Copied" : "Copy"}</button>}
        </> : null}
    </section>
  )
}

// Name, what prepares it on every start, what runs it, where, its URL path and a fixed port if it needs one.
function AppForm({ app, taken, onSave, onCancel }: { app?: ProjectApp; taken: string[]; onSave: (app: ProjectApp) => void; onCancel: () => void }) {
  const [name, setName] = useState(app?.name ?? "")
  const [prepare, setPrepare] = useState(app?.prepare?.join("\n") ?? "")
  const [run, setRun] = useState(app?.run ?? "")
  const [cwd, setCwd] = useState(app?.cwd ?? "")
  const [urlPath, setUrlPath] = useState(app?.url_path ?? "")
  const [port, setPort] = useState(app?.port ? String(app.port) : "")
  const [problem, setProblem] = useState("")

  function submit(event: FormEvent) {
    event.preventDefault()
    const next = name.trim()
    const fixed = Number(port.trim())
    if (!namePattern.test(next)) return setProblem("Use lowercase letters, numbers and hyphens.")
    if (next !== app?.name && taken.includes(next)) return setProblem("That name is already in use.")
    if (!run.trim()) return setProblem("Enter the command that runs it.")
    if (port.trim() && !(Number.isInteger(fixed) && fixed >= 1 && fixed <= 65535)) return setProblem("Enter a port from 1 to 65535, or leave it empty.")
    onSave({
      ...app, name: next, run: run.trim(),
      prepare: prepare.split("\n").map((line) => line.trim()).filter(Boolean),
      cwd: cwd.trim() || undefined,
      url_path: urlPath.trim() ? urlPath.trim().replace(/^(?!\/)/, "/") : undefined,
      port: port.trim() ? fixed : undefined,
    })
  }

  const field = "flex flex-col gap-(--s1)"
  const fieldInput = "bg-(--bg)"
  return (
    <form onSubmit={submit} aria-label={app ? `Edit ${app.name}` : "Add app"}
      onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel() } }}
      className="my-(--s2) flex flex-col gap-(--s3) bg-(--surface) p-(--s4)">
      <label className={field}>Name
        <Input autoFocus spellCheck={false} value={name} placeholder="web" className={fieldInput} onChange={(event) => setName(event.target.value)} />
      </label>
      <label className={field}>Prepare
        <textarea rows={2} spellCheck={false} value={prepare} placeholder="bun install" onChange={(event) => setPrepare(event.target.value)}
          className="w-full resize-y bg-(--bg) px-(--s3) py-(--s2) font-(family-name:--mono) text-(length:--t-meta) outline-none focus:shadow-[inset_0_-2px_0_var(--ring)]" />
      </label>
      <label className={field}>Run
        <Input spellCheck={false} value={run} placeholder="bun run dev" className={cn(fieldInput, "font-(family-name:--mono)")} onChange={(event) => setRun(event.target.value)} />
      </label>
      <div className="flex gap-(--s3) max-[760px]:flex-col">
        <label className={cn(field, "flex-2")}>Folder
          <Input spellCheck={false} value={cwd} placeholder="Project root" className={fieldInput} onChange={(event) => setCwd(event.target.value)} />
        </label>
        <label className={cn(field, "flex-1")}>Path
          <Input spellCheck={false} value={urlPath} placeholder="/" className={fieldInput} onChange={(event) => setUrlPath(event.target.value)} />
        </label>
        <label className={cn(field, "flex-1")}>Port on main
          <Input inputMode="numeric" value={port} placeholder="Any" className={fieldInput} onChange={(event) => setPort(event.target.value)} />
        </label>
      </div>
      {problem && <FieldError>{problem}</FieldError>}
      <div className="flex items-center justify-end gap-(--s3)">
        <Button type="button" size="sm" onClick={onCancel}>Cancel</Button>
        <Button type="submit" size="sm" variant="primary">{app ? "Save" : "Add"}</Button>
      </div>
    </form>
  )
}

export function EnvGroup({ machine, machineName, directory }: { machine: string; machineName: string; directory: string }) {
  const query = useQuery(appsQuery(machine, directory))
  const connections = useQuery(connectionsQuery(false))
  const change = useAppChanges(machine, machineName, directory)
  const [editing, setEditing] = useState<string>()
  const [adding, setAdding] = useState(false)
  const [draft, setDraft] = useState({ name: "", value: "", secret: false })
  const [problem, setProblem] = useState("")
  const env = query.data?.env ?? []
  const readOnly = query.data?.source === "snapshot"
  const vault = (connections.data?.credentials ?? []).filter((row) => row.kind === "env")
  // Vault names this project could use and does not declare yet.
  const fromVault = [...new Set(vault.flatMap((row) => row.names))].filter((name) => !env.some((item) => item.name === name))
  if (!query.isSuccess) return null

  function add(event: FormEvent) {
    event.preventDefault()
    const name = draft.name.trim()
    if (!envPattern.test(name)) return setProblem("Use letters, digits and underscores, not starting with a digit.")
    if (env.some((row) => row.name === name)) return setProblem("That variable is already set.")
    change.mutate({ kind: "env", name, entry: draft.secret ? { secret: true } : { value: draft.value } })
    setDraft({ name: "", value: "", secret: false })
    setProblem("")
    setAdding(false)
  }

  // A secret is bound to one Vault connection that holds its name. One holder binds by itself.
  function declare(name: string) {
    change.mutate({ kind: "env", name, entry: { secret: true } })
    const holders = vault.filter((row) => row.names.includes(name))
    if (holders.length === 1) change.mutate({ kind: "bind", name, credential: holders[0]!.id })
  }

  return (
    <Group title="Environment">
      {env.map((row) => {
        const holders = vault.filter((item) => item.names.includes(row.name))
        const remove = !readOnly && <button type="button" aria-label={`Remove ${row.name}`} data-context-label="Remove" data-context-danger className={quiet}
          onClick={() => change.mutate({ kind: "env", name: row.name, entry: null })}>Remove</button>
        return (
          <Row key={row.name} title={row.name} meta={row.secret ? row.optional ? "Secret · optional" : "Secret" : undefined} action={remove}>
            {row.secret ? row.bound ? <span className={metaText}>set</span> : (
              <Menu>
                <MenuTrigger render={<button type="button" aria-label={`Set ${row.name}`} className={cn(word, !row.optional && "text-(--danger)")}>Not set</button>} />
                <MenuContent align="end">
                  {holders.map((item) => <MenuItem key={item.id} onClick={() => change.mutate({ kind: "bind", name: row.name, credential: item.id })}>{`From ${item.label}`}</MenuItem>)}
                  <MenuItem render={<Link to="/system" hash="vault" />}>New in Vault…</MenuItem>
                </MenuContent>
              </Menu>
            ) : editing === row.name
              ? <Input autoFocus aria-label={`Value of ${row.name}`} defaultValue={row.value} spellCheck={false} className="w-56 max-w-[45vw] font-(family-name:--mono)"
                  onKeyDown={(event) => {
                    if (event.key === "Escape") setEditing(undefined)
                    if (event.key === "Enter") event.currentTarget.blur()
                  }}
                  onBlur={(event) => {
                    if (editing !== row.name) return
                    setEditing(undefined)
                    if (event.currentTarget.value !== row.value) change.mutate({ kind: "env", name: row.name, entry: { value: event.currentTarget.value } })
                  }} />
              : <button type="button" aria-label={`Edit ${row.name}`} data-context-label="Edit" disabled={readOnly} onClick={() => setEditing(row.name)}
                  className="max-w-[45vw] truncate font-(family-name:--mono) text-(length:--t-meta) underline decoration-2 underline-offset-4 hover:bg-(--press)">{row.value || "empty"}</button>}
          </Row>
        )
      })}
      {readOnly ? null : adding ? <form onSubmit={add} aria-label="Add a variable" onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); setAdding(false) } }}
        className="mt-(--s3) flex flex-wrap items-center gap-(--s3)">
        <Input autoFocus aria-label="Name" placeholder="NAME" spellCheck={false} value={draft.name} className="w-48 flex-1 font-(family-name:--mono)"
          onChange={(event) => { setDraft({ ...draft, name: event.target.value }); setProblem("") }} />
        {!draft.secret && <Input aria-label="Value" placeholder="Value" autoComplete="off" spellCheck={false} value={draft.value} className="w-48 flex-1 font-(family-name:--mono)"
          onChange={(event) => setDraft({ ...draft, value: event.target.value })} />}
        <button type="button" role="switch" aria-checked={draft.secret} className={cn(word, !draft.secret && "font-normal text-(--text2)")}
          onClick={() => setDraft({ ...draft, secret: !draft.secret })}>Secret</button>
        <Button type="submit" size="sm">Add</Button>
      </form> : <div className="flex min-h-(--row-h-2) items-center gap-(--s5)">
        {env.length === 0 && <span className={metaText}>No variables</span>}
        <button type="button" className={word} onClick={() => setAdding(true)}>Add variable</button>
        {fromVault.length > 0 && (
          <Menu>
            <MenuTrigger render={<button type="button" className={word}>From Vault</button>} />
            <MenuContent align="end">
              {fromVault.map((name) => <MenuItem key={name} onClick={() => declare(name)}>{name}</MenuItem>)}
            </MenuContent>
          </Menu>
        )}
      </div>}
      {problem && <FieldError>{problem}</FieldError>}
    </Group>
  )
}

// The apps running in this chat's own checkout (its worktree's copy, never main's), one click from its header.
export function ChatApps({ machine, directory, phone }: { machine: string; directory?: string; phone?: boolean }) {
  const query = useQuery({ ...appsQuery(machine, directory ?? ""), enabled: Boolean(directory) })
  const running = (query.data?.apps ?? []).filter((app) => app.instance?.state === "running" && app.instance.url)
  return running.slice(0, 2).map(({ name, instance }) => (
    <a key={name} href={instance!.url} target="_blank" rel="noreferrer" title={shortURL(instance!.url!)} className={cn(word, "shrink-0 self-center")}>{phone ? name : `Open ${name}`}</a>
  ))
}
