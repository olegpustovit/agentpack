import type { ProjectCheckout, ProjectRow, SessionInfo } from "@/lib/api-types"
import { basename, plural } from "@/lib/format"
import { ApiError, routeMissing } from "@/lib/api"
import type { ListedSession } from "./group"
import type { StartChoices } from "./choices"
import { projectDirectory, projectOrigin } from "./git"

export const agentIds = ["claude", "codex", "grok", "omp", "opencode", "agent", "agy"]

// What "+" and New session start in a folder: this browser's last choice there, else the folder's newest launch.
export function defaultAgent(remembered: StartChoices, launches: { harness: string; mode: string }[]) {
  const harness = remembered.harness ?? launches[0]?.harness ?? "claude"
  const mode = (remembered.harness === harness && remembered.mode) || launches.find((launch) => launch.harness === harness)?.mode || "default"
  return { harness, mode }
}

// Row action availability. Non-interactive sessions have no browser terminal.
export function sessionRules(session: ListedSession) {
  const pending = session.provisionalStart === "claim"
  const offline = session.offline || Boolean(session.archived_at) || pending
  const nonInteractive = session.state.interactive === false
  return {
    rename: !session.archived_at && !pending,
    // Closed sessions live in History; a cold one (archived_at) can still be reopened into the list, read-only.
    reopen: Boolean(session.closed_at) && !pending,
    restart: !offline && !nonInteractive,
    // A stopped chat starts its agent again on the same conversation.
    resume: !offline && session.transport === "acp" && !session.state.running && Boolean(session.ended_at),
    stop: !offline && !session.ended_at && session.state.running,
    // Closing this stops work in progress: a terminal agent may be mid-turn; an idle chat with nothing to wake for is not.
    busy: !offline && !session.ended_at && session.state.running && (session.transport !== "acp" || session.conversation_state !== "idle" || Boolean(session.waiting?.length)),
    reconnect: !offline && !nonInteractive,
    projectSettings: !session.offline && !pending,
    // A chat moves with its worktree (or a copy of its folder's changes); its helpers stop and stay behind.
    move: !offline && session.transport === "acp" && !session.parent_id && !session.closed_at && Boolean(session.directory),
    // Close writes the replicated row, so an offline machine's sessions can go too.
    // A starting chat's agent is on its way up; Stop it once it runs.
    close: !session.closed_at && !session.archived_at && !pending && !(session.conversation_state === "starting" && !session.ended_at),
  }
}

// A rejected request (4xx) drops the restart's operation id. A server error or a
// transport failure keeps it, so the retry is the same intent and the gateway can de-duplicate it.
export function reusesOperationId(error: unknown): boolean {
  return !(error instanceof ApiError && error.status >= 400 && error.status < 500)
}

// An older gateway refuses the unknown first_images field, also through a peer proxy and whatever the size.
// Never a 502: that is also an offline peer or a lost reply, where the chat may have started.
export function needsImagesUpdate(error: unknown, images: boolean): boolean {
  return images && (routeMissing(error) || (error instanceof ApiError && error.status === 400 && error.message === "invalid request"))
}

export type SessionView = "chat" | "terminal"

// `data` is the image's base64 bytes.
export type FirstImage = { name: string; width: number; height: number; data: string }

export function startSessionBody(input: {
  directory: string
  harness: string
  mode: string
  view: SessionView
  agentSessionId?: string
  prompt?: string
  sendOnResume?: boolean
  images?: FirstImage[]
  model?: string
  effort?: string
  // "new" or the path of an existing worktree of directory; absent runs in the folder itself.
  worktree?: string
  worktreeName?: string
  carry?: boolean
  gitIdentity?: string
  github?: { account: string; owner: string; name: string; branch: string }
}) {
  // Whether this start carries a first message: its text and its images travel together.
  const sending = input.view === "chat" && (!input.agentSessionId || input.sendOnResume)
  const message = sending ? input.prompt?.trim() : undefined
  const model = input.view === "chat" ? input.model?.trim() : undefined
  const effort = input.view === "chat" ? input.effort?.trim() : undefined
  return {
    directory: input.directory,
    harness: input.harness,
    mode: input.mode.trim(),
    transport: input.view === "chat" ? "acp" : "terminal",
    ...(input.agentSessionId ? { agent_session_id: input.agentSessionId } : {}),
    ...(message ? { first_message: message } : {}),
    ...(sending && input.images?.length ? { first_images: input.images } : {}),
    ...(model ? { model } : {}),
    ...(effort ? { effort } : {}),
    ...(input.gitIdentity !== undefined ? { git_identity: input.gitIdentity } : {}),
    ...(input.github ? { github: input.github } : {}),
    ...(input.worktree ? { worktree: input.worktree, ...(input.worktreeName ? { worktree_name: input.worktreeName } : {}), ...(input.carry ? { carry: true } : {}) } : {}),
  }
}

// Modes the project defines, plus any it was launched with that it no longer lists. A CLI launch records "".
export function modeChoices(project: Pick<ProjectRow, "modes" | "launches">): string[] {
  const names = project.modes.map((mode) => mode.name)
  for (const launch of project.launches) names.push(launch.mode || "default")
  if (names.length === 0) names.push("default")
  return [...new Set(names)]
}

// What the chosen mode leaves out. Unknown modes (older peers) turn nothing off.
export function modeEffect(project: Pick<ProjectRow, "modes">, name: string) {
  const mode = project.modes.find((item) => item.name === name)
  return {
    offPackages: new Set(mode?.off_packages ?? []),
    partialPackages: new Set(mode?.partial_packages ?? []),
    offMCP: new Set(mode?.off_mcp ?? []),
  }
}

// A folder whose directory is known while its project contents are still being read.
export function stubRow(directory: string): ProjectRow {
  return { directory, name: basename(directory), folder_id: "", available: true, unavailable_reason: "", last_used: "", launches: [], packages: [], mcp: [], modes: [], error: "" }
}

// A project can still be browsed on an offline peer before this browser has loaded its folders.
export function offlineProjects(sessions: SessionInfo[]): ProjectRow[] {
  const rows = new Map<string, ProjectRow>()
  for (const session of sessions) {
    if (!session.directory || !session.harness) continue
    const directory = session.project_key ? session.directory : projectDirectory(session)
    const lastUsed = session.last_used ?? session.started_at ?? ""
    const row = rows.get(directory) ?? { ...stubRow(directory), available: false, details_deferred: true, last_used: lastUsed, project_origin: session.project_origin, key: session.project_key, checkouts: session.project_key ? [{ directory, kind: session.worktree_of ? "worktree" : "main", main: session.worktree_of }] : undefined }
    if (!row.launches.some((launch) => launch.harness === session.harness && launch.mode === session.mode)) {
      row.launches.push({ harness: session.harness, mode: session.mode, last_used: lastUsed })
    }
    if (row.checkouts?.[0]) row.checkouts[0].sessions = (row.checkouts[0].sessions ?? 0) + 1
    rows.set(directory, row)
  }
  return [...rows.values()]
}

// One folder on one machine. The key matches the sidebar's machine + folder subheads.
export type ProjectPlace = { key: string; machine: string; machineName: string; online: boolean; row: ProjectRow; checkout?: ProjectCheckout }
// A remote identifies a project. Paths identify its individual checkouts.
export type MergedProject = { key: string; name: string; lastUsed: number; origin: string; places: ProjectPlace[] }

export function placeKey(machine: string, directory: string): string {
  return `${machine}\0${directory.replace(/[\\/]+$/, "")}`
}

export function canStart(place: ProjectPlace): boolean {
  return place.online && place.row.available
}

// Machines in list order, each with the folders it reported. Startable places come first, newest first.
export function mergeProjects(machines: { id: string; name: string; online: boolean }[], rows: Record<string, ProjectRow[] | undefined>): MergedProject[] {
  const merged = new Map<string, MergedProject>()
  for (const machine of machines) {
    for (const row of rows[machine.id] ?? []) {
      const origin = projectOrigin(row) || (row.key && !row.key.startsWith("local:") && !row.key.startsWith("dir:") ? row.key : "")
      const name = row.key && row.name || origin.split("/").pop() || basename(row.directory) || row.directory
      const projectKey = row.key || origin || `folder:${name}`
      const project = merged.get(projectKey) ?? { key: projectKey, name, origin, lastUsed: 0, places: [] }
      merged.set(projectKey, project)
      for (const checkout of row.checkouts?.length ? row.checkouts : [undefined]) {
        const directory = checkout?.directory ?? row.directory
        const key = placeKey(machine.id, directory)
        if (project.places.some((place) => place.key === key)) continue
        const checkoutRow = directory === row.directory ? row : {
          ...stubRow(directory), key: row.key, project_origin: row.project_origin,
          available: row.available, unavailable_reason: row.unavailable_reason, details_deferred: true,
        }
        project.places.push({ key, machine: machine.id, machineName: machine.name, online: machine.online, row: checkoutRow, checkout })
      }
      project.lastUsed = Math.max(project.lastUsed, Date.parse(row.last_used) || 0)
    }
  }
  const used = (place: ProjectPlace) => Date.parse(place.row.last_used) || 0
  for (const project of merged.values()) {
    project.places.sort((a, b) => Number(a.checkout?.kind === "worktree") - Number(b.checkout?.kind === "worktree") || Number(canStart(b)) - Number(canStart(a)) || used(b) - used(a) || a.machineName.localeCompare(b.machineName))
  }
  return [...merged.values()].sort((a, b) => b.lastUsed - a.lastUsed || a.name.localeCompare(b.name))
}

// Dropdown label: the machine, its parent folder when that machine has two folders of this name, and why it cannot start.
export function placeLabel(place: ProjectPlace, places: ProjectPlace[]): string {
  const twins = places.filter((other) => other.machine === place.machine).length > 1
  return [place.machineName, twins && place.row.directory, placeProblem(place)].filter(Boolean).join(" · ")
}

// Why a session cannot start there; empty when it can.
export function placeProblem(place: ProjectPlace): string {
  if (!place.online) return "offline"
  return place.row.available ? "" : place.row.unavailable_reason || "folder missing"
}

const DAY = 24 * 60 * 60 * 1000

export function projectGroups(projects: MergedProject[], machine: string, agent: string, query: string, now: number) {
  const needle = query.trim().toLowerCase()
  const shown = projects.flatMap((item) => {
    const places = item.places.filter((place) =>
      (machine === "all" || machine === place.machine) &&
      (agent === "all" || place.row.launches.some((launch) => launch.harness === agent)) &&
      [item.name, item.origin, place.row.directory, place.machineName, place.checkout?.branch].some((part) => part?.toLowerCase().includes(needle)),
    )
    if (!places.length) return []
    const lastUsed = Math.max(0, ...places.map((place) => Date.parse(place.row.last_used) || 0))
    return [{ ...item, places, lastUsed }]
  }).sort((a, b) => b.lastUsed - a.lastUsed || a.name.localeCompare(b.name))
  return [
    { label: "Today", rows: shown.filter((item) => item.lastUsed && now - item.lastUsed < DAY) },
    { label: "This week", rows: shown.filter((item) => item.lastUsed && now - item.lastUsed >= DAY && now - item.lastUsed < 7 * DAY) },
    { label: "Older", rows: shown.filter((item) => item.lastUsed && now - item.lastUsed >= 7 * DAY) },
    { label: "Found on machines", rows: shown.filter((item) => !item.lastUsed) },
  ]
}

export function projectLocation(item: MergedProject, machine: string): string {
  if (machine !== "all") return item.places[0]?.row.directory ?? ""
  if (item.places.some((place) => place.checkout)) return plural(item.places.length, "checkout")
  const names = [...new Set(item.places.map((place) => place.machineName))]
  return [...names.slice(0, 2), ...(names.length > 2 ? [`+${names.length - 2}`] : [])].join(" · ")
}
