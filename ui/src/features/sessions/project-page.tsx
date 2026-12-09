import { useEffect, useState, type FormEvent } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { RowSkeleton, Working } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { ProjectGitGroup } from "@/features/git-identities/commits-as"
import { identitiesQuery } from "@/features/git-identities/model"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { installMCP, installPackage } from "@/features/sessions/package-mutations"
import type { LibraryProject, PackageItem } from "@/features/sessions/package-model"
import { agentpacksQuery, artifactsQuery, catalogQuery, packagesQuery, useSettled } from "@/features/sessions/package-queries"
import { useLibrary } from "@/features/sessions/use-library"
import { useMachines } from "@/features/machines/queries"
import { connectionsQuery, serverName } from "@/features/settings/connections-model"
import { api, ApiError, errorText, routeMissing, traceOf } from "@/lib/api"
import type { CatalogItem, MCPServerInput, ProjectMCP, ProjectPackage } from "@/lib/api-types"
import { basename, harnessName, shortAge } from "@/lib/format"
import { newIntentID, useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { cn } from "@/lib/utils"
import { object, string } from "@/lib/validate"
import { Group } from "@/features/system/row"
import { ProjectSignInStatus, ServerLogin, useProjectSignIn } from "./project-sign-in"
import { loginPatch, putSettings, type Patch } from "./project-settings"
import { CheckoutList, useCheckoutRemoval } from "./checkout-list"
import { useProjectPack } from "./project-pack"
import { AppsGroup, EnvGroup } from "./project-apps"
import { Row } from "./project-row"
import { counted, LocalGroup, type LocalChange, type LocalRejection } from "./local-items"
import { mergeProjects, placeKey } from "./rules"
import { projectsQuery, selectedProjectQuery, sessionsQuery, useListedSessions } from "./queries"
import { projectDirectory } from "./git"
import { lastActivity, sessionLabel } from "./group"
import { sessionGlyphState, sessionStatusWord } from "./session-status"
import { hero, meta as metaText, pane, quiet, word , primary } from "./galley"

// Saved from a project's own skills: library/<id>.
const shortSource = (module: string) => module.startsWith("library/") ? "Library" : module.replace(/^github\.com\//i, "")
const isNameTaken = (error: unknown) => error instanceof ApiError && error.status === 409 && (error.code === "name_taken" || error.message === "name_taken")
const previewDigest = (raw: unknown, label: string) => string(object(raw, label).preview_digest, `${label}.preview_digest`)
const moduleOf = (spec: string) => spec.split("@")[0]!.toLowerCase()
// A server is named for agents by the project; anything that runs it from a package manager or a container is a command.
const mcpNamePattern = /^[a-z0-9_-]+$/i
const runner = /^(npx|bunx|uvx|uv|pnpm|yarn|bun|deno|docker|node|python3?)\s/

// "owner/repo", "github.com/owner/repo/path@ref" or a pasted GitHub URL. Returns the spec install accepts.
export function sourceSpec(input: string): string | undefined {
  const text = input.trim()
  if (/^https?:\/\//i.test(text) && !/^https?:\/\/(www\.)?github\.com\//i.test(text)) return undefined
  const value = text.replace(/^https?:\/\/(www\.)?/, "").replace(/\.git$/, "").replace(/\/+$/, "")
  if (!/^(github\.com\/)?[\w-]+\/[\w.-]+(\/[\w./-]+)?(@[\w./-]+)?$/.test(value)) return undefined
  return value.startsWith("github.com/") ? value : `github.com/${value}`
}

// What one pasted line adds: a URL is an HTTP server (SSE when its path ends in /sse), anything else a command
// and its arguments. The name comes from the host or the package, unless one is given, and never repeats one in use.
export function serverFrom(input: string, name: string, taken: string[]): MCPServerInput | undefined {
  const text = input.trim()
  let server: MCPServerInput
  if (/^https?:\/\//i.test(text)) {
    if (!URL.canParse(text)) return undefined
    // shortcut: transport is guessed from the path (SSE is deprecated in the MCP spec); add a choice if a server breaks it.
    server = { name: serverName(text).toLowerCase(), url: text, type: /\/sse\/?$/i.test(new URL(text).pathname) ? "sse" : "http" }
  } else {
    const [command, ...args] = (text.match(/"[^"]*"|'[^']*'|\S+/g) ?? []).map((part) => part.replace(/^(["'])(.*)\1$/, "$2"))
    if (!command) return undefined
    const pkg = args.find((arg) => /[/@]|mcp/i.test(arg)) ?? args.find((arg) => !arg.startsWith("-")) ?? command
    const clean = (part = "") => part.replace(/^@/, "").replace(/\.(js|ts|py)$/, "").replace(/^(mcp-server-|server-|mcp-)|(-mcp-server|-server|-mcp)$/g, "")
    const parts = pkg.replace(/(.)@[^/]*$/, "$1").split(/[\\/]/)
    const last = clean(parts.at(-1))
    server = { name: /^(mcp|server)?$/.test(last) && parts.length > 1 ? clean(parts.at(-2)) : last, command, args }
  }
  const base = name.trim() || server.name.replace(/[^\w-]+/g, "-") || "server"
  let unique = base
  for (let number = 2; !name.trim() && taken.some((existing) => existing.toLowerCase() === unique.toLowerCase()); number++) unique = `${base}-${number}`
  return { ...server, name: unique }
}

// The search box also takes a pasted server: a URL that isn't a GitHub source, or a command run by a package manager.
export function pastedServer(input: string, taken: string[]): MCPServerInput | undefined {
  const text = input.trim()
  return (/^https?:\/\//i.test(text) ? !sourceSpec(text) : runner.test(text)) ? serverFrom(text, "", taken) : undefined
}

// One thing this project has, or could have: installed here, pinned elsewhere in the mesh, or in a catalog.
type Entry = {
  key: string
  kind: "skill" | "plugin" | "mcp"
  name: string
  description?: string
  from?: string
  // Other projects in the mesh that already use it.
  elsewhere: LibraryProject[]
  pkg?: ProjectPackage
  server?: ProjectMCP
  // Loaded because a plugin depends on it.
  included?: boolean
  spec?: string
  add?: MCPServerInput
  // Typed or pasted rather than found: installing clears the search.
  pasted?: boolean
}

type ProjectChange = {
  key: string
  directory: string
  request: () => Promise<unknown>
  describeFailure: (error: unknown) => string
  add?: Entry
  remove?: boolean
  toggle?: boolean
  login?: string
  rename?: string
  server?: MCPServerInput
  step?: string
  pasted?: string
  outcome?: { message: string; undo: () => Promise<unknown> }
  local?: LocalChange
}

const kindLabel = { skill: "Skill", plugin: "Plugin", mcp: "MCP server" }

// A project: start a chat here, what it loads (plain rows plus one field that adds more), and its chats.
// Nothing to save; Remove offers Undo.
export function ProjectPage({ machine, directory: initialDirectory, install, find }: { machine: string; directory: string; install: boolean; find?: string }) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const targetMachine = useMachines().find((item) => item.id === machine)
  const machineName = targetMachine?.name ?? machine
  const projects = useQuery(projectsQuery(machine))
  const removal = useCheckoutRemoval()
  const [selected, setSelected] = useState(initialDirectory)
  const [knownKey, setKnownKey] = useState<string>()
  const listed = projects.data?.find((item) => item.directory === initialDirectory || item.checkouts?.some((checkout) => checkout.directory === initialDirectory))
  if (listed?.key && listed.key !== knownKey) setKnownKey(listed.key)
  const parent = listed ?? (knownKey ? projects.data?.find((item) => item.key === knownKey) : undefined)
  const checkouts = parent && mergeProjects([{ id: machine, name: machineName, online: targetMachine?.online !== false }], { [machine]: [parent] })[0]?.places
  const visible = checkouts?.filter((checkout) => !removal.hidden.has(checkout.key))
  const directory = visible?.find((checkout) => checkout.row.directory === selected)?.row.directory ?? visible?.[0]?.row.directory ?? selected
  const readCheckout = parent?.details_deferred === true || Boolean(parent && parent.directory !== directory)
  const details = useQuery({ ...selectedProjectQuery(machine, directory), enabled: readCheckout })
  const active = readCheckout ? details : projects
  const project = readCheckout ? details.data ?? undefined : parent
  const { items: library, inputs } = useLibrary()
  const [text, setText] = useState(find ?? "")
  const needle = text.trim().toLowerCase()
  const search = useSettled(text.trim())
  const catalog = useQuery(catalogQuery(search))
  const catalogLoading = search !== text.trim() || catalog.isPending || catalog.isPlaceholderData
  const artifacts = useQuery({ ...artifactsQuery(machine, directory), enabled: Boolean(project?.available) })
  const connections = useQuery(connectionsQuery(false))
  const credentials = connections.data?.credentials ?? []
  const signIn = useProjectSignIn(() => connections.refetch({ throwOnError: true }))
  const [changes, setChanges] = useState<{ id: string; input: ProjectChange; since: number }[]>([])
  const [editing, setEditing] = useState<string>()
  const [confirm, setConfirm] = useState<ProjectMCP>()
  const [localRejected, setLocalRejected] = useState<LocalRejection>()
  const [allChats, setAllChats] = useState(false)
  const identities = useQuery(identitiesQuery)
  const { sessions, queries: sessionQueries } = useListedSessions()

  const refresh = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: projectsQuery(machine).queryKey }),
    queryClient.invalidateQueries({ queryKey: selectedProjectQuery(machine, directory).queryKey }),
    queryClient.invalidateQueries({ queryKey: packagesQuery(machine).queryKey }),
    queryClient.invalidateQueries({ queryKey: agentpacksQuery(machine).queryKey }),
    queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey }),
    queryClient.invalidateQueries({ queryKey: artifactsQuery(machine, directory).queryKey }),
    queryClient.invalidateQueries({ queryKey: ["library", "catalog"] }),
  ])
  const pack = useProjectPack(machine, directory, project, inputs.find((input) => input.machine.id === machine)?.agentpacks ?? [], refresh)
  const failure = (error: unknown) => routeMissing(error) ? `Update agentpack on ${machineName} to change this project.` : errorText(error)
  const settle = (id: string) => setChanges((current) => current.filter((change) => change.id !== id))
  const changeProject = useIntent({
    scope: { id: `project:${machine}:${directory}` },
    request: (input: ProjectChange) => input.request(),
    apply: (input, id) => {
      const since = Date.now()
      setChanges((current) => [...current, { id, input, since }])
      const pasted = input.pasted
      if (pasted) setText((current) => current === pasted ? "" : current)
      return () => {
        settle(id)
        if (pasted) setText((current) => current || pasted)
      }
    },
    accepted: async (_, { outcome }, id) => {
      await refresh()
      settle(id)
      if (outcome) {
        const undo = () => void outcome.undo().then(refresh, (error: unknown) => hud.error(failure(error), undo, error))
        hud.success(outcome.message, undo)
      }
    },
    failed: (error, input, retry) => {
      if (input.local && isNameTaken(error)) {
        const message = error.message === "name_taken" ? `A package named ${input.local.name} already exists.` : error.message
        setLocalRejected({ key: input.local.operation, items: input.local.items.map((item) => item.id), name: input.local.name, message })
        return
      }
      if (error instanceof ApiError && error.status === 409) void refresh()
      hud.error(input.describeFailure(error), routeMissing(error) ? undefined : retry, error)
    },
  })

  // `undo` reverses the change from the activity viewer, as Close does.
  function apply(key: string, patch: Patch, outcome?: { message: string; undo: Patch }, afterSignIn = false) {
    // An older gateway refuses the unknown rename_mcp field as an invalid request.
    const describe = (error: unknown) => patch.rename_mcp && error instanceof ApiError && error.status === 400 && error.message === "invalid request"
      ? `Update agentpack on ${machineName} to rename servers`
      : failure(error)
    changeProject.mutate({
      key, directory,
      request: () => putSettings(machine, directory, patch, afterSignIn),
      describeFailure: (error) => `Couldn't update ${name}. ${describe(error)}`,
      remove: Boolean(patch.remove_mcp?.length),
      step: patch.remove_mcp?.length ? `Removing ${patch.remove_mcp[0]}` : undefined,
      toggle: Object.values(patch.mcp_enabled ?? {})[0],
      login: Object.values(patch.logins ?? {})[0] ?? Object.values(patch.plugin_logins ?? {})[0]?.credential,
      rename: Object.values(patch.rename_mcp ?? {})[0],
      server: patch.servers?.[0],
      outcome: outcome && { message: outcome.message, undo: () => putSettings(machine, directory, outcome.undo) },
    })
  }

  const name = parent?.name || project?.name || basename(directory)
  const packages = project?.packages ?? []
  const servers = project?.mcp ?? []

  // Catalog entries describe what is installed too, matched by module or by server name and URL.
  const catalogItems = catalogLoading && needle ? [] : catalog.data?.items ?? []
  const catalogKey = (item: CatalogItem) => item.spec ? `pkg:${moduleOf(item.spec)}` : `mcp:${(item.server?.name ?? item.name).toLowerCase()}`
  const described = new Map(catalogItems.map((item) => [catalogKey(item), item]))
  const libraryByModule = new Map<string, PackageItem>()
  const libraryServers = new Map<string, LibraryProject[]>()
  for (const item of library) {
    if (item.type === "skill" || item.type === "plugin") for (const module of item.sources) libraryByModule.set(module.toLowerCase(), item)
    if (item.type === "mcp") libraryServers.set(item.name.toLowerCase(), item.projects)
  }
  const others = (list: LibraryProject[] = []) => list.filter((place) => !(place.machine === machineName && place.directory === directory))

  const entries = new Map<string, Entry>()
  for (const pkg of packages) {
    const key = `pkg:${pkg.module.toLowerCase()}`
    const info = described.get(key)
    entries.set(key, {
      key, kind: pkg.kind === "plugin" ? "plugin" : "skill", name: pkg.name || basename(pkg.module), description: info?.description,
      from: info?.publisher ?? shortSource(pkg.module), elsewhere: others(libraryByModule.get(pkg.module.toLowerCase())?.projects),
      ...(pkg.direct ? { pkg } : { included: true }),
    })
  }
  for (const server of servers) {
    const key = `mcp:${server.name.toLowerCase()}`
    const info = described.get(key) ?? catalogItems.find((item) => item.server?.url && item.server.url === server.url)
    const detail = server.source === "plugin" && server.module ? `from ${basename(server.module)}` : server.host || server.launcher
    entries.set(key, { key, kind: "mcp", name: server.name, description: info?.description, from: detail, elsewhere: others(libraryServers.get(server.name.toLowerCase())), server })
  }
  for (const item of library) {
    if (item.type !== "skill" && item.type !== "plugin") continue
    // Saved Library packages come from /api/library/catalog so live heads install as following and tombstones stay hidden.
    if (item.module.startsWith("library/")) continue
    const key = `pkg:${item.module.toLowerCase()}`
    if (entries.has(key)) continue
    const info = described.get(key)
    entries.set(key, { key, kind: item.type, name: item.name, description: info?.description, from: info?.publisher ?? shortSource(item.module), elsewhere: others(item.projects), spec: `${item.module}@${item.commit}` })
  }
  for (const item of catalogItems) {
    const key = catalogKey(item)
    if (entries.has(key) || (!item.spec && !item.server)) continue
    entries.set(key, {
      key, kind: item.kind, name: item.name, description: item.description, from: item.publisher ?? item.source,
      elsewhere: item.kind === "mcp" ? others(libraryServers.get(item.name.toLowerCase())) : item.spec ? others(libraryByModule.get(moduleOf(item.spec))?.projects) : [],
      ...(item.spec ? { spec: item.spec } : { add: item.server }),
    })
  }

  const pendingRows = new Set<string>()
  const pendingInstalls = new Set<string>()
  for (const { input } of changes.filter(({ input }) => input.directory === directory)) {
    pendingRows.add(input.key)
    if (input.remove) {
      entries.delete(input.key)
      pendingInstalls.delete(input.key)
    } else if (input.add) {
      if (!entries.get(input.key)?.pkg && !entries.get(input.key)?.server) entries.set(input.key, input.add)
      pendingInstalls.add(input.key)
    } else {
      const entry = entries.get(input.key)
      if (!entry?.server) continue
      const name = input.rename ?? entry.name
      const key = input.rename ? `mcp:${name.toLowerCase()}` : input.key
      const url = input.server?.url ?? entry.server.url
      const server = {
        ...entry.server, name, url,
        host: input.server?.url ? new URL(input.server.url).host : entry.server.host,
        transport: input.server?.type ?? entry.server.transport,
        disabled: input.toggle === undefined ? entry.server.disabled : !input.toggle,
        login: input.login ?? entry.server.login,
      }
      if (key !== input.key) entries.delete(input.key)
      entries.set(key, { ...entry, key, name, server, from: server.host || entry.from })
      pendingRows.add(key)
    }
  }
  const localPending = changes.flatMap(({ input }) => input.directory === directory && input.local ? [input.local] : [])
  const working = changes.find(({ input }) => input.directory === directory && input.step)
  const taken = [...entries.values()].filter((entry) => entry.server || (entry.kind === "mcp" && pendingInstalls.has(entry.key))).map((entry) => entry.name)
  const all = [...entries.values()]
  // Pinned in the mesh first (already downloaded and verified), then the catalogs.
  const rank = (entry: Entry) => entry.pkg || entry.server || entry.included ? 0 : entry.elsewhere.length > 0 ? 1 : 2
  // Catalog servers (`add`) were already matched by the registry, which searches more than it returns.
  const results = needle ? all.filter((entry) => entry.add || `${entry.name} ${entry.description ?? ""} ${entry.from ?? ""}`.toLowerCase().includes(needle))
    .sort((a, b) => rank(a) - rank(b)) : []
  const spec = sourceSpec(text)
  if (spec && !entries.has(`pkg:${moduleOf(spec)}`)) results.unshift({ key: `source:${spec}`, kind: "plugin", name: shortSource(spec), description: "Install from this GitHub source", from: "GitHub", elsewhere: [], spec, pasted: true })
  const pasted = pastedServer(text, taken)
  if (pasted) results.unshift({ key: `add:${pasted.name}`, kind: "mcp", name: pasted.name, description: pasted.url ?? [pasted.command, ...(pasted.args ?? [])].join(" "), from: pasted.url ? new URL(pasted.url).host : "Command", elsewhere: [], add: pasted, pasted: true })

  // A found entry turns into its installed row in place; a pasted one clears the search, since its new row is
  // named differently from what was typed. A failure stays on the row with the text kept.
  function installEntry(entry: Entry, namedServer?: MCPServerInput) {
    const server = namedServer ?? entry.add
    const spec = entry.spec
    const key = server ? `mcp:${server.name.toLowerCase()}` : spec ? `pkg:${moduleOf(spec)}` : entry.key
    if ((!server && !spec) || pendingInstalls.has(key)) return
    // The install routes, not a settings edit: they resolve and record the pin (npm version, commit) in pack.lock.
    const title = server?.name ?? entry.name
    changeProject.mutate({
      key, directory,
      request: () => server ? installMCP(machine, directory, server, true) : installPackage(machine, directory, spec!, true),
      describeFailure: (error) => `Couldn't install ${title}. ${failure(error)}`,
      add: { ...entry, key, name: title, pasted: false },
      step: `Installing ${title}`,
      pasted: entry.pasted ? text : undefined,
    })
  }

  function removePackage(key: string, pkg: ProjectPackage, title: string) {
    changeProject.mutate({
      key, directory,
      request: () => api("/api/packages", { machine, method: "DELETE", body: { directory, module: pkg.module }, signal: AbortSignal.timeout(30_000) }),
      describeFailure: (error) => routeMissing(error) || (error instanceof ApiError && error.status === 405)
        ? `Update agentpack on ${machineName} to remove packages`
        : `Couldn't remove ${title}. ${errorText(error)}`,
      remove: true,
      step: `Removing ${title}`,
      outcome: {
        message: `Removed ${title} from ${name}`,
        undo: () => {
          const spec = pkg.url?.startsWith("file:///")
            ? decodeURIComponent(new URL(pkg.url).pathname).replace(/^\/([a-z]:\/)/i, "$1")
            : `${pkg.module}@${pkg.commit}`
          return installPackage(machine, directory, spec, true)
        },
      },
    })
  }

  // Saving copies the files into the Library; moving also deletes them here and depends on the package instead.
  const selection = (change: LocalChange) => ({
    directory, operation_id: change.operation, items: change.items.map(({ id, content_hash }) => ({ id, content_hash })),
    ...(change.package ? { package_id: change.package.id, expected_revision: change.package.revision } : { name: change.name }),
  })
  const extract = (body: object) => api<unknown>("/api/projects/artifacts/extract", { machine, body, signal: AbortSignal.timeout(60_000) })
  const previewExtract = async (change: LocalChange) => previewDigest(await extract(selection(change)), "extract preview")
  function saveLocal(change: LocalChange) {
    setLocalRejected(undefined)
    const key = `local:${change.name}`
    let digest = change.digest
    changeProject.mutate({
      key, directory, local: change,
      request: async () => {
        if (!change.move) return api("/api/library/packages", { machine, body: selection(change), signal: AbortSignal.timeout(60_000) })
        const pending = digest ?? previewExtract(change)
        const preview_digest = await pending.catch((error: unknown) => {
          digest = undefined
          throw error
        })
        return extract({ ...selection(change), preview_digest })
      },
      describeFailure: (error) => `Couldn't ${change.move ? "move" : "save"} ${change.name}. ${failure(error)}`,
      add: change.move ? { key, kind: "plugin", name: change.name, from: "Library", elsewhere: [] } : undefined,
      step: `${change.move ? "Moving" : "Saving"} ${counted(change.items)} to ${change.name}`,
    })
  }

  // Put back undoes a move the person made here, so it previews and applies in one go.
  function putBack(key: string, receipt: string, title: string) {
    const operation_id = newIntentID()
    const putBackRequest = (body: object) => api<unknown>("/api/projects/artifacts/put-back", { machine, body: { directory, receipt, operation_id, ...body }, signal: AbortSignal.timeout(60_000) })
    changeProject.mutate({
      key, directory, remove: true,
      request: async () => putBackRequest({ preview_digest: previewDigest(await putBackRequest({}), "put-back preview") }),
      describeFailure: (error) => `Couldn't put back ${title}. ${failure(error)}`,
      step: `Putting back ${title}`,
    })
  }

  function removeServer(server: ProjectMCP) {
    // A command server's arguments are not in the project read, so it cannot be put back: that one asks first.
    if (!server.url) return setConfirm(server)
    setEditing(undefined)
    apply(`mcp:${server.name.toLowerCase()}`, { remove_mcp: [server.name] }, { message: `Removed ${server.name} from ${name}`, undo: { servers: [{ name: server.name, url: server.url, type: server.transport }] } })
  }

  function setLogin(server: ProjectMCP, url: string, id: string, afterSignIn = false) {
    apply(`mcp:${server.name.toLowerCase()}`, loginPatch(server, url, id), undefined, afterSignIn)
  }

  function row(entry: Entry) {
    const { key, pkg, server } = entry
    // Installed rows say where it comes from; results also say what it is.
    const meta = [needle || server ? kindLabel[entry.kind] : undefined, entry.from].filter(Boolean).join(" · ")
    const common = { title: entry.name, meta, description: needle ? entry.description : undefined, pending: pendingRows.has(key) }
    if (pendingInstalls.has(key) && !pkg && !server) return <Row key={key} {...common}>{needle && <span className={metaText}>Installed</span>}</Row>
    const receipt = pkg && artifacts.data?.extracted?.find((moved) => moved.module ? moved.module.toLowerCase() === pkg.module.toLowerCase() : moved.name === pkg.name)
    if (pkg && receipt) {
      return <Row key={key} {...common} meta="Library · moved out of this repo" action={<button type="button" data-context-label="Put back" className={quiet}
        onClick={() => putBack(key, receipt.id, entry.name)}>Put back</button>} />
    }
    if (pkg) {
      return (
        <Row key={key} {...common} action={<button type="button" aria-label={`Remove ${entry.name}`} data-context-label="Remove" data-context-danger className={quiet}
          onClick={() => removePackage(key, pkg, entry.name)}>Remove</button>}>
          {needle && <span className={metaText}>Installed</span>}
        </Row>
      )
    }
    if (server) {
      const on = !server.disabled
      const { url } = server
      const manifest = server.source === "manifest"
      if (manifest && editing === server.name) {
        return <ServerForm key={key} server={server} machine={machine} directory={directory} machineName={machineName} onCancel={() => setEditing(undefined)} onRemove={() => removeServer(server)}
          onSave={(name, next) => {
            const rename_mcp = name !== server.name ? { [server.name]: name } : undefined
            if (!rename_mcp && !next) return setEditing(undefined)
            apply(key, { rename_mcp, servers: next ? [next] : [] })
            setEditing(undefined)
          }} />
      }
      const action = manifest && <button type="button" aria-label={`Edit ${server.name}`} data-context-label="Edit" className={quiet} onClick={() => setEditing(server.name)}>Edit</button>
      return (
        <Row key={key} {...common} dim={!on} action={action}
          state={<button type="button" role="switch" aria-checked={on} aria-label={`Use ${server.name}`} data-context-label={on ? "Turn off" : "Turn on"} className={cn(word, "min-w-(--ctl)", !on && "font-normal text-(--text2)")} onClick={() => {
            apply(key, { mcp_enabled: { [server.name]: !on } })
          }}>{on ? "On" : "Off"}</button>}>
          {url && on && <ServerLogin server={server} url={url} credentials={credentials} canConnect={!connections.isPending}
            signIn={signIn} onChoose={(id, afterSignIn) => setLogin(server, url, id, afterSignIn)} />}
        </Row>
      )
    }
    if (entry.pasted && entry.add) {
      const server = entry.add
      return <PastedServerRow key={text} {...common} name={server.name} taken={taken} onInstall={(name) => installEntry(entry, { ...server, name })} />
    }
    if (entry.included) return <Row key={key} {...common}><span className={metaText}>Included by a plugin</span></Row>
    return <Row key={key} {...common}><button type="button" aria-label={`Install ${entry.name}`} data-context-label="Install" className={cn(word, "self-center")} onClick={() => installEntry(entry)}>Install</button></Row>
  }

  const ready = project?.available && !project.error
  const unavailable = active.isError ? errorText(active.error)
    : !active.isPending && !project ? "Project folder unavailable."
    : project && !project.available ? project.unavailable_reason || "Project folder unavailable."
    : project?.error
  const catalogProblem = catalog.isError
    ? routeMissing(catalog.error) || (catalog.error instanceof ApiError && catalog.error.status === 404) ? "This gateway needs an update to search the catalog." : "Couldn't reach the catalog, so only this project and packages pinned elsewhere were searched."
    : catalog.data?.sources.filter((source) => source.error).map((source) => `Couldn't reach ${source.name}. ${source.error}`).join(" ")
  const installed = all.filter((entry) => entry.pkg || entry.server || pendingInstalls.has(entry.key))
  // Needs-you first, then the latest.
  const chats = sessions.filter((session) => session.machine === machine && !session.closed_at && !session.parent_id &&
    [directory, ...(checkouts?.map((entry) => entry.row.directory) ?? [])].includes(projectDirectory(session)))
    .sort((a, b) => Number(sessionGlyphState(b) === "needsYou") - Number(sessionGlyphState(a) === "needsYou") || (lastActivity(b) ?? "").localeCompare(lastActivity(a) ?? ""))
  const now = Date.now()

  return (
    <div className="h-full min-h-0 flex-1 overflow-y-auto bg-(--bg)">
      <div data-motion="pane" className={cn(pane, "gap-(--s5) max-[760px]:pt-(--s5)!")}>
        <header className="flex flex-col gap-(--s3)">
          <h1 className={hero}>{name}</h1>
          <p className={cn(metaText, "wrap-anywhere")}>{`${machineName} · ${directory}`}</p>
          {project?.pack && project.pack.state !== "none" && <div>{pack.chip}</div>}
          {ready && targetMachine?.online !== false && (
            <Link to="/sessions" search={{ new: "1", launch: "chat", machine, folder: directory }} className={cn(primary, "mt-(--s3) self-start")}>New chat here</Link>
          )}
        </header>

        {active.isPending && !project && <RowSkeleton lines={2} />}
        {unavailable && <div className="flex flex-col items-start gap-(--s4)">
          <p role="alert" className="text-(length:--t-body)">{unavailable}{traceOf(active.error) && <> · Trace {traceOf(active.error)}</>}</p>
          <div className="flex items-center gap-(--s6)">
            <Link to="/sessions" search={{ new: "1", machine }} className={primary}>Choose another folder</Link>
            <button type="button" className={word} onClick={() => void active.refetch()}>Try again</button>
          </div>
        </div>}

        <div className="ledger">
        {ready && <AppsGroup machine={machine} machineName={machineName} directory={directory} />}
        {ready && <EnvGroup machine={machine} machineName={machineName} directory={directory} />}
        {ready && (
          <Group title="Packages">
            {pack.banner}
            {installed.map(row)}
            {working?.input.step && <Working label={working.input.step} since={working.since} />}
            <ProjectSignInStatus signIn={signIn} />
            {connections.isError && <FieldError>Couldn't load logins. <button type="button" className={word} onClick={() => void connections.refetch()}>Retry</button>{traceOf(connections.error) && <> · Trace {traceOf(connections.error)}</>}</FieldError>}
            <input type="search" autoFocus={install} aria-label="Add a package or MCP server" placeholder="Add a package or MCP server" value={text} autoComplete="off" spellCheck={false}
              onChange={(event) => setText(event.target.value)}
              onKeyDown={(event) => { if (event.key === "Escape" && text) { event.preventDefault(); setText("") } }}
              className="mt-(--s3) h-(--row-h-2) w-full bg-(--surface) px-(--s4) text-(length:--t-body) outline-none placeholder:text-(--text2) focus:shadow-[inset_0_-3px_0_var(--ring)]" />
            {needle && (
              <section aria-label="Results">
                {results.filter((entry) => !entry.pkg && !entry.server && !pendingInstalls.has(entry.key)).slice(0, 7).map(row)}
                {catalogProblem ? <p role="status" className={cn(metaText, "flex flex-wrap items-center gap-(--s3)")}>{catalogProblem}{traceOf(catalog.error) && <> · Trace {traceOf(catalog.error)}</>}<button type="button" className={quiet} onClick={() => void catalog.refetch()}>Retry</button></p>
                  : catalogLoading ? <RowSkeleton />
                  : results.length === 0 && <p className={cn(metaText, "py-(--s3)")}>Nothing matches. Paste a GitHub source like owner/repo, or a server's URL or command.</p>}
              </section>
            )}
          </Group>
        )}

        {ready && (artifacts.data ? (
          <LocalGroup key={directory} project={name} items={artifacts.data.items} pending={localPending} canMove={artifacts.data.extraction.allowed}
            rejected={localRejected} onSave={saveLocal} preview={previewExtract} />
        ) : routeMissing(artifacts.error) ? (
          <Group title="In this repo">
            <Row state={<span className={metaText}>Needs update</span>} title={`Update agentpack on ${machineName} to see local skills.`} dim />
          </Group>
        ) : artifacts.isError && !(artifacts.error instanceof ApiError && artifacts.error.status === 403) ? (
          <Group title="In this repo">
            <FieldError>Couldn't load local skills. <button type="button" className={word} onClick={() => void artifacts.refetch()}>Retry</button>{traceOf(artifacts.error) && <> · Trace {traceOf(artifacts.error)}</>}</FieldError>
          </Group>
        ) : null)}

        {(checkouts?.length ?? 0) > 1 && <Group title="Folders">
          <CheckoutList label="Project checkouts" rows={checkouts ?? []} active={placeKey(machine, directory)} removal={removal}
            onSelect={(entry) => {
              if (entry.row.directory !== directory) {
                pack.reset()
                setEditing(undefined)
                setLocalRejected(undefined)
                setSelected(entry.row.directory)
              }
            }}
            onNewSession={(entry) => void navigate({ to: "/sessions", search: { new: "1", launch: "chat", machine: entry.machine, folder: entry.row.directory } })} />
        </Group>}

        {ready && Boolean(identities.data?.identities.length) && <ProjectGitGroup machine={machine} machineName={machineName} directory={directory} />}

        {(chats.length > 0 || sessionQueries.firstLoadPending || sessionQueries.errors[machine]) && <Group title="Chats">
          {sessionQueries.firstLoadPending && chats.length === 0 && <RowSkeleton />}
          {sessionQueries.errors[machine] && <FieldError>Couldn't load chats. <button type="button" className={word} onClick={() => void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })}>Retry</button>{traceOf(sessionQueries.errors[machine]) && <> · Trace {traceOf(sessionQueries.errors[machine])}</>}</FieldError>}
          <ul>
            {(allChats ? chats : chats.slice(0, 7)).map((session) => {
              const state = sessionGlyphState(session)
              const when = lastActivity(session)
              const status = state === "needsYou" ? "needs you" : sessionStatusWord(session, false)?.toLowerCase()
              return (
                <li key={session.id}>
                  <Link to="/sessions/$machine/$sessionId" params={{ machine, sessionId: session.id }}
                    className={cn("-ml-[16px] flex min-h-(--row-h-2) flex-col justify-center border-l-[6px] border-transparent pl-[10px] hover:bg-(--press)", state === "needsYou" && "border-(--signal)")}>
                    <span className={cn("truncate text-(length:--t-body)", state === "needsYou" && "font-[650]")}>{sessionLabel(session)}</span>
                    <span className={cn(metaText, "truncate")}>{[status, when && shortAge(new Date(when), now), harnessName(session.harness)].filter(Boolean).join(" · ")}</span>
                  </Link>
                </li>
              )
            })}
          </ul>
          {!allChats && chats.length > 7 && <button type="button" className={word} onClick={() => setAllChats(true)}>{`All ${chats.length}`}</button>}
        </Group>}
        </div>

        {removal.alert}
        {pack.overlays}
        <ConfirmAlert open={Boolean(confirm)} onOpenChange={(open) => { if (!open) setConfirm(undefined) }}>
          {confirm && (
            <ConfirmAlertContent title={`Remove “${confirm.name}”?`} destructiveLabel="Remove" destructive={false}
              description={`Agents in ${name} lose its tools. Its command can't be restored from here.`}
              onConfirm={() => {
                apply(`mcp:${confirm.name.toLowerCase()}`, { remove_mcp: [confirm.name] })
                setConfirm(undefined)
              }} />
          )}
        </ConfirmAlert>
      </div>
    </div>
  )
}

// Which login a remote server uses, as a pop-up of logins ending in "Add account…", as a printer pop-up ends
// in "Add Printer…". No login yet, or one that expired, is a Sign in button.
function PastedServerRow({ name, taken, onInstall, ...row }: {
  name: string
  taken: string[]
  onInstall: (name: string) => void
  meta?: string
  description?: string
  pending?: boolean
  error?: string
}) {
  const [draft, setDraft] = useState(name)
  const [problem, setProblem] = useState("")
  const next = draft.trim()
  return <Row {...row} error={problem || row.error}
    title={<Input aria-label="Server name" className="max-w-36" value={draft} onChange={(event) => {
      setDraft(event.target.value)
      setProblem("")
    }} />}>
    <Button type="button" size="sm" aria-label={`Install ${next || name}`} onClick={() => {
      if (!mcpNamePattern.test(next)) return setProblem("Use only letters, numbers, hyphens, or underscores.")
      if (taken.some((existing) => existing.toLowerCase() === next.toLowerCase())) return setProblem("That server name is already in use.")
      onInstall(next)
    }}>Install</Button>
  </Row>
}

// Edits a project server in place of its row.
function ServerForm({ server, machine, directory, machineName, onCancel, onSave, onRemove }: {
  server: ProjectMCP
  machine: string
  directory: string
  machineName: string
  onCancel: () => void
  onSave: (name: string, server?: MCPServerInput) => void
  onRemove: () => void
}) {
  const [name, setName] = useState(server.name)
  const [source, setSource] = useState(server.url ?? "")
  const initialTransport = server.transport || "http"
  const [transport, setTransport] = useState(initialTransport)
  const [commandDraft, setCommandDraft] = useState<{ command: string; args: string; cwd: string }>()
  const [original, setOriginal] = useState<typeof commandDraft>()
  const [readError, setReadError] = useState<{ message: string; cause?: unknown }>()
  const [readAttempt, setReadAttempt] = useState(0)
  const [problem, setProblem] = useState("")
  const remote = server.launcher === "remote" || Boolean(server.url)
  const serverName = server.name

  useEffect(() => {
    if (remote) return
    const controller = new AbortController()
    void api<MCPServerInput>("/api/projects/mcp-command", {
      machine, query: { directory, name: serverName }, signal: AbortSignal.any([controller.signal, AbortSignal.timeout(15_000)]),
    }).then((definition) => {
      if (controller.signal.aborted) return
      if (!definition?.command) {
        setReadError({ message: "Couldn't load the command." })
        return
      }
      const fields = { command: definition.command, args: JSON.stringify(definition.args ?? []), cwd: definition.cwd ?? "" }
      setOriginal(fields)
      setCommandDraft(fields)
    }, (error: unknown) => {
      if (!controller.signal.aborted) setReadError({ cause: error, message: routeMissing(error)
        ? `Update agentpack on ${machineName} to edit command settings.`
        : errorText(error) })
    })
    return () => controller.abort()
  }, [machine, directory, machineName, remote, serverName, readAttempt])

  function submit(event: FormEvent) {
    event.preventDefault()
    const trimmed = name.trim()
    setProblem("")
    if (trimmed !== server.name && !mcpNamePattern.test(trimmed)) {
      return setProblem("Use only letters, numbers, hyphens, or underscores.")
    }
    let next: MCPServerInput | undefined
    if (server.url && (source.trim() !== server.url || transport !== initialTransport)) {
      const url = source.trim()
      if (!/^https?:\/\//i.test(url) || !URL.canParse(url)) return setProblem("Enter an http or https URL.")
      next = { name: trimmed, url, type: transport }
    }
    if (commandDraft && original && commandDraft !== original) {
      const { command, cwd } = commandDraft
      if (!command.trim()) return setProblem("Enter a command.")
      const rawArgs = commandDraft.args.trim() || "[]"
      let args: unknown
      try {
        args = JSON.parse(rawArgs)
      } catch {
        return setProblem("Enter arguments as a JSON array of strings.")
      }
      if (!Array.isArray(args) || args.some((arg) => typeof arg !== "string")) {
        return setProblem("Enter arguments as a JSON array of strings.")
      }
      if (command !== original.command || JSON.stringify(args) !== original.args || cwd !== original.cwd) {
        next = { name: trimmed, command, args, ...(cwd !== original.cwd ? { cwd } : {}) }
      }
    }
    onSave(trimmed, next)
  }

  return (
    <form onSubmit={submit} onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel() } }}
      aria-label={`Edit ${server.name}`} className="flex flex-col gap-(--s3) bg-(--surface) p-(--s4)">
      <label className="flex flex-col gap-(--s1)">Name
        <Input autoFocus value={name} onChange={(event) => setName(event.target.value)} />
      </label>
      {server.url && <label className="flex flex-col gap-(--s1)">URL
        <Input value={source} onChange={(event) => setSource(event.target.value)} placeholder="https://…" />
      </label>}
      {server.url && <div className="flex flex-col gap-(--s1)">
        <span>Transport</span>
        <Select value={transport} onValueChange={(value) => { if (value) setTransport(value) }}>
          <SelectTrigger aria-label="Transport"><SelectValue /></SelectTrigger>
          <SelectContent>
            <SelectItem value="http">Streamable HTTP</SelectItem>
            <SelectItem value="sse">Server-Sent Events</SelectItem>
          </SelectContent>
        </Select>
      </div>}
      {!remote && !commandDraft && !readError && <RowSkeleton lines={2} />}
      {commandDraft && <>
        <label className="flex flex-col gap-(--s1)">Command
          <Input spellCheck={false} value={commandDraft.command}
            onChange={(event) => setCommandDraft({ ...commandDraft, command: event.target.value })} />
        </label>
        <label className="flex flex-col gap-(--s1)">Arguments
          <textarea rows={2} spellCheck={false} value={commandDraft.args}
            onChange={(event) => setCommandDraft({ ...commandDraft, args: event.target.value })}
            className="w-full resize-y border-b-2 border-(--edge) bg-(--bg) px-(--s3) py-(--s2) outline-none focus:border-(--ring)" />
          <span className="text-(length:--fs-sm) text-(--fg2)">JSON array, for example <code>["--port", "3000"]</code></span>
        </label>
        <label className="flex flex-col gap-(--s1)">Working directory
          <Input spellCheck={false} value={commandDraft.cwd} placeholder="Default"
            onChange={(event) => setCommandDraft({ ...commandDraft, cwd: event.target.value })} />
        </label>
      </>}
      {problem && <FieldError>{problem}</FieldError>}
      {readError && <FieldError>{readError.message} <button type="button" className={word} onClick={() => { setReadError(undefined); setReadAttempt((attempt) => attempt + 1) }}>Retry</button>{traceOf(readError.cause) && <> · Trace {traceOf(readError.cause)}</>}</FieldError>}
      <div className="flex items-center gap-(--s3)">
        <Button type="button" size="sm" variant="ghost" className="text-(--danger-word)" onClick={onRemove}>Remove server</Button>
        <Button type="button" size="sm" className="ms-auto" onClick={onCancel}>Cancel</Button>
        <Button type="submit" size="sm" variant="primary">Save</Button>
      </div>
    </form>
  )
}
