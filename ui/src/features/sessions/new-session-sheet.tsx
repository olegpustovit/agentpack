import { Crew } from "@/features/crew/crew"
import { MASCOTS } from "@/features/crew/generator"
import { projectLabel, useCrewAgents } from "@/features/crew/queries"
import { lazy, Suspense, useEffect, useId, useRef, useState, type FormEvent } from "react"
import { useNavigate } from "@tanstack/react-router"
import { useMutation, useQuery } from "@tanstack/react-query"
import { FieldError } from "@/components/kit/forms"
import { basename, harnessName, plural } from "@/lib/format"
import { Picker, type Choice } from "./picker"
import { hero, meta, pane, pick, primary, quiet, word, value as underlined } from "./galley"
import { loadStartChoices } from "./choices"
import {
  GithubSourceDetail,
  githubStartLabel,
  repoKey,
  useGithubAccounts,
  useGithubRepoSearch,
  useGithubSelection,
  type GithubListedRepo,
} from "./github-source"
import { SessionGitSelect } from "@/features/git-identities/commits-as"
import { MACHINE } from "@/features/git-identities/model"
import { isFolderPath } from "./folder-path"
import { Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { useMachineQueries, useMachines, useReplicatedQueries } from "@/features/machines/queries"
import { agentsQuery, type AgentAccount } from "@/features/agents/queries"
import { applyHint, atQuery, commandSpans, filterAtHints, filterSlashHints, moveHint, slashQuery, type ComposerHint } from "@/features/conversation/composer-hints"
import { ComposerHintsMenu } from "@/features/conversation/composer-hints-menu"
import { configRole, parseConfigOptions, type ConfigOption } from "@/features/conversation/config-options"
import { agentSnapshotQuery } from "@/features/conversation/queries"
import { AttachmentRow } from "@/features/conversation/attachment-row"
import { filesFromClipboard, isPreviewImage } from "@/features/conversation/composer-attach"
import { loadImageSize, revokePreview } from "@/features/conversation/upload-blob"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { api, ApiError, errorText, LOCAL, routeMissing } from "@/lib/api"
import type { AgentSession, ProjectRow } from "@/lib/api-types"
import { cn } from "@/lib/utils"
import { agentIds, canStart, defaultAgent, mergeProjects, modeChoices, offlineProjects, placeKey, placeLabel, projectGroups, projectLocation, stubRow, type FirstImage, type MergedProject, type ProjectPlace, type SessionView } from "./rules"
import { useStartSession, type StartInput } from "./start"
import { branchSlug, worktreeFolderInProject, worktreesQuery } from "./git"
import { foundQuery, projectFilesQuery, projectsQuery, selectedProjectQuery, sessionsQuery } from "./queries"
import { FolderBrowser, useFolderBrowser } from "./folder-browser"

const AgentSignIn = lazy(() => import("@/features/agents/sign-in").then((module) => ({ default: module.SignIn })))
const automaticChoice = "\0"
// The gateway's limits on a first message.
const maxImages = 32
const maxImageBytes = 20 * 1024 * 1024

type SheetImage = FirstImage & { size: number; previewUrl: string }

function readBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result).split(",")[1] ?? "")
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
  })
}

async function readAttachment(file: File): Promise<SheetImage> {
  const image = isPreviewImage(file.type)
  const [{ width, height }, data] = await Promise.all([image ? loadImageSize(file) : { width: 0, height: 0 }, readBase64(file)])
  // A blob: preview, because the gateway's CSP refuses data: images.
  return { name: file.name, width, height, data, size: file.size, previewUrl: image ? URL.createObjectURL(file) : "" }
}

function launchChoices(option: Extract<ConfigOption, { type: "select" }>, label: string) {
  const last = option.items.find((item) => item.value === option.value)?.label
  return [
    { value: automaticChoice, label: `${label}: automatic`, detail: last ? `Last used: ${last}` : undefined },
    ...option.items.map((item) => ({ ...item, disabled: Boolean(item.disabledReason), detail: item.disabledReason })),
  ]
}

function chatUnavailableReason(error: unknown, machine: string): string | undefined {
  if (routeMissing(error)) {
    return `Update Agentpack on ${machine} before starting Chat. Terminal remains available.`
  }
  const message = error instanceof Error ? error.message : ""
  if (message.includes("Node.js is required for ACP chat")) {
    return `Install Node.js on ${machine} to use Chat, or choose Terminal.`
  }
  return undefined
}

// An agent that isn't signed in can't list its past chats; the sign-in line below covers it.
const signInError = (error: unknown) => error instanceof Error && /authentication required|login required|not signed in/i.test(error.message)

// The right pane as an empty chat: opened from ?new=1, and what shows when no chat is open.
export function NewChat(props: {
  initialMachine?: string
  initialDirectory?: string
  // A personal agent to start with (?with=).
  initialAgent?: string
  initialPrompt?: string
  onPrompt?: (prompt: string) => void
  // Absent when this pane is the resting state, which has nowhere to go back to.
  onClose?: () => void
}) {
  const start = useStartSession({ onAccepted: (input) => props.onPrompt?.(input.agentSessionId && !input.sendOnResume ? input.prompt ?? "" : "") })
  return <NewChatForm {...props} start={start} />
}

function NewChatForm({ initialMachine, initialDirectory, initialAgent, initialPrompt, onPrompt, onClose, start }: Parameters<typeof NewChat>[0] & { start: ReturnType<typeof useStartSession> }) {
  const machines = useMachines()
  const crew = useCrewAgents()
  const [ownId, setOwnId] = useState(initialAgent)
  const own = crew.agents.find((agent) => agent.id === ownId)
  const projectQueries = useMachineQueries(projectsQuery)
  const foundQueries = useMachineQueries(foundQuery)
  const sessionQueries = useReplicatedQueries(sessionsQuery).byMachine
  const online = machines.filter((machine) => machine.online)
  // Default to the requested folder or the newest startable project.
  const [picked, setPicked] = useState<{ machine: string; row: ProjectRow; browsed?: boolean } | undefined>(() =>
    initialMachine && initialDirectory ? { machine: initialMachine, row: stubRow(initialDirectory) } : undefined,
  )
  const [selectedProject, setSelectedProject] = useState<string | null>(null)
  const [chosenPlace, setChosenPlace] = useState<string | null>(null)
  const [harness, setHarness] = useState<string | null>(null)
  const [mode, setMode] = useState<string | null>(null)
  const [chosenView, setView] = useState<SessionView | null>(null)
  const [resume, setResume] = useState(false)
  const [resumeId, setResumeId] = useState("")
  // Who this session commits as, when it differs from the project's identity; dropped when the project changes.
  const [gitChoice, setGitChoice] = useState<{ key: string; id?: string }>()
  const navigate = useNavigate()
  const [prompt, setPrompt] = useState(initialPrompt ?? "")
  // Closing the sheet discards these, as it discards the typed text.
  const [images, setImages] = useState<SheetImage[]>([])
  const [imageError, setImageError] = useState<string>()
  const [reading, setReading] = useState(false)
  const fileRef = useRef<HTMLInputElement>(null)
  const imagesRef = useRef(images)
  useEffect(() => { imagesRef.current = images }, [images])
  useEffect(() => () => { for (const image of imagesRef.current) revokePreview(image.previewUrl) }, [])
  const [query, setQuery] = useState("")
  const [folderPath, setFolderPath] = useState("~/")
  const [browseFolders, setBrowseFolders] = useState(false)
  // An explicit browsing choice overrides the machine suggested by the project filter.
  const [browseOn, setBrowseOn] = useState<string | null>(null)
  const isPhone = useIsPhone()
  const [projectOpen, setProjectOpen] = useState(false)
  const [newWorktree, setNewWorktree] = useState(false)
  const [carry, setCarry] = useState(true)
  const [pickedGithub, setPickedGithub] = useState<GithubListedRepo | null>(null)
  const [signInTarget, setSignInTarget] = useState<{ machine: string; name: string; account: AgentAccount }>()
  const [modelPicks, setModelPicks] = useState<Record<string, string>>({})
  const [effortPicks, setEffortPicks] = useState<Record<string, string>>({})
  const [hintIndex, setHintIndex] = useState(0)
  const [hintsClosed, setHintsClosed] = useState(false)
  const [caret, setCaret] = useState<{ draft: string; at: number }>()
  const worktreeControl = useRef<HTMLDivElement>(null)
  const promptRef = useRef<HTMLTextAreaElement>(null)
  const backdropRef = useRef<HTMLDivElement>(null)
  const worktreeErrorId = useId()
  const hintsId = useId()
  const check = useMutation({ mutationFn: start.check })

  const now = Date.now()
  const machineFilter = initialMachine && !initialDirectory && machines.some((machine) => machine.id === initialMachine) ? initialMachine : "all"
  const filteredMachine = machines.find((machine) => machine.id === machineFilter)
  const browserMachine = machines.find((machine) => machine.id === browseOn && machine.online)
    ?? filteredMachine
    ?? machines.find((machine) => machine.id === LOCAL && machine.online)
    ?? online[0]
  const browsing = browseFolders && Boolean(browserMachine)
  const needsFoldersUpdate = (machine: string) => foundQueries.byMachine[machine]?.needsUpdate === true || projectQueries.byMachine[machine]?.needsUpdate === true
  const rows: Record<string, ProjectRow[] | undefined> = {}
  const foundRows: Record<string, ProjectRow[] | undefined> = {}
  for (const machine of machines) {
    rows[machine.id] = projectQueries.byMachine[machine.id]?.data
    if (machine.online && !needsFoldersUpdate(machine.id)) {
      const used = new Set(rows[machine.id]?.flatMap((row) => [row.directory, ...(row.checkouts ?? []).map((checkout) => checkout.directory)]))
      foundRows[machine.id] = foundQueries.byMachine[machine.id]?.data?.filter((row) => !used.has(row.directory))
    } else if (!machine.online && !rows[machine.id]?.length) {
      rows[machine.id] = offlineProjects(sessionQueries[machine.id]?.data ?? [])
    }
  }
  const browser = useFolderBrowser(
    browserMachine,
    browserMachine ? needsFoldersUpdate(browserMachine.id) || Boolean(browserMachine.needsUpdate) : false,
    browsing,
    folderPath,
    rows[browserMachine?.id ?? ""] ?? [],
  )
  const projectRows = Object.fromEntries(machines.map(({ id }) => [id, [...rows[id] ?? [], ...foundRows[id] ?? []]]))
  const projects = mergeProjects(machines, projectRows)
  const groups = projectGroups(projects, machineFilter, query, now)
  const shown = groups.flatMap((group) => group.rows)
  const githubAccounts = useGithubAccounts()
  const githubSearchEnabled = !githubAccounts.needsUpdate && githubAccounts.accounts.length > 0
  const githubSearch = useGithubRepoSearch({
    enabled: githubSearchEnabled,
    accounts: githubAccounts.accounts,
    query,
    excludeOrigins: new Set(shown.map((item) => item.origin)),
  })
  const githubRepos = githubSearchEnabled ? githubSearch.repos : []
  const listTotal = projects.length

  const requested = picked && placeKey(picked.machine, picked.row.directory)
  const pickedRow = picked && (picked.browsed
    ? picked.row
    : projectRows[picked.machine]?.find((row) => placeKey(picked.machine, row.directory) === requested ||
      row.checkouts?.some((item) => placeKey(picked.machine, item.directory) === requested)) ?? picked.row)
  const pickedProject = picked && pickedRow ? mergeProjects(machines, { [picked.machine]: [pickedRow] })[0] : undefined
  const shownProject = shown.find((item) => item.places.some(canStart)) ?? shown[0]
  const selected = pickedProject ?? shown.find((item) => item.key === selectedProject)
    ?? projects.find((item) => item.key === selectedProject)
    ?? projects.find((item) => own?.projects[0] && (item.key === own.projects[0].project_key || item.name === projectLabel(own.projects[0].project_key))) ?? shownProject
  const listedProject = projects.find((item) => item.key === selected?.key)
  const project = pickedGithub ? undefined : pickedProject && !listedProject?.places.some((entry) => entry.key === requested)
    ? pickedProject
    : listedProject
  const availablePlaces = (project?.places ?? [])
  const defaultPlaces = shown.find((item) => item.key === project?.key)?.places ?? availablePlaces
  const recentPlace =
    availablePlaces.find((item) => item.key === chosenPlace) ??
    availablePlaces.find((item) => item.key === requested) ??
    defaultPlaces.find(canStart) ?? defaultPlaces[0] ?? availablePlaces.find(canStart) ?? availablePlaces[0]
  const origin = project?.origin ?? ""
  const githubOrigin = /^github\.com\/([^/]+)\/([^/]+)$/.exec(origin)
  const cloneRepo = githubOrigin && githubSearchEnabled ? githubSearch.byOrigin.get(origin) ?? {
    owner: githubOrigin[1]!,
    name: githubOrigin[2]!,
    accounts: [...githubAccounts.accounts].sort((a, b) =>
      Number(b.owners.some((owner) => owner.toLowerCase() === githubOrigin[1])) -
      Number(a.owners.some((owner) => owner.toLowerCase() === githubOrigin[1])),
    ).map((account) => account.id),
  } : null
  const targetMachine = chosenPlace?.startsWith("clone:") ? chosenPlace.slice("clone:".length) : null
  const githubRepo = pickedGithub ?? (targetMachine ? cloneRepo : null)
  const fromGithub = Boolean(githubRepo)
  const githubMachine = targetMachine
    ? machines.find((machine) => machine.id === targetMachine)
    : online.find((machine) => machine.id === machineFilter) ?? online.find((machine) => machine.id === LOCAL) ?? online[0]
  const githubSelection = useGithubSelection({ repo: fromGithub ? githubRepo : null, machine: githubMachine })
  // GitHub reuses the same place/row plumbing as Recent, pointed at the checkout path.
  const checkoutPath = githubSelection.checkout?.path
  const githubPlace: ProjectPlace | undefined = fromGithub && checkoutPath && githubMachine ? {
    key: placeKey(githubMachine.id, checkoutPath),
    machine: githubMachine.id,
    machineName: githubMachine.name,
    online: githubMachine.online,
    row: projectRows[githubMachine.id]?.find((entry) => entry.directory === checkoutPath) ?? stubRow(checkoutPath),
  } : undefined
  const place = fromGithub ? githubPlace : recentPlace
  const summary = place?.row
  // A not-yet-cloned GitHub repo has no folder on disk yet — skip queries that need one.
  const folderReady = !fromGithub || githubSelection.checkout?.reuse === true
  // The suggested project is visible as soon as the sheet opens. Wait for a
  // choice before asking a Mac to inspect that particular project on disk.
  const explicit = fromGithub
    ? Boolean(githubPlace)
    : Boolean(project && (requested === place?.key || project.key === selectedProject || chosenPlace === place?.key))
  const projectDetails = useQuery({
    ...selectedProjectQuery(place?.machine ?? "", summary?.directory ?? ""),
    enabled: folderReady && Boolean((fromGithub || explicit) && place?.online && summary?.details_deferred),
  })
  const row = projectDetails.data ?? summary
  const registered = Boolean(place && (place.checkout || rows[place.machine]?.some((entry) => entry.available && placeKey(place.machine, entry.directory) === place.key && entry.folder_id === place.row.folder_id)))
  const placeQuery = place ? projectQueries.byMachine[place.machine] : undefined
  const contentsLoading = Boolean(folderReady && (placeQuery?.pending && !row?.folder_id || projectDetails.isLoading))
  const newest = row?.launches[0]
  // What this browser last started here wins over the folder's newest launch.
  const remembered = row ? loadStartChoices(row.directory) : {}
  const accounts = useQuery({ ...agentsQuery(place?.machine ?? ""), enabled: Boolean(place?.online) })
  const usual = defaultAgent(remembered, row?.launches ?? []).harness
  const harnessId = harness ?? own?.harness ?? (accounts.data?.find((item) => item.harness === usual)?.installed === false
    ? accounts.data.find((item) => item.installed && agentIds.includes(item.harness))?.harness ?? usual : usual)
  const modes = row ? modeChoices(row) : ["default"]
  const modeValue = mode && modes.includes(mode) ? mode : remembered.mode && modes.includes(remembered.mode) && (!harness || harness === remembered.harness) ? remembered.mode : newest?.mode || "default"
  const view = chosenView ?? remembered.view ?? "chat"
  const resuming = !fromGithub && view === "chat" && resume
  const branchName = `ap/${branchSlug(view === "chat" ? prompt : "")}`
  const machineName = place?.machineName ?? "this machine"
  const gitKey = place && row ? `${place.machine}:${row.directory}` : ""
  const gitPick = gitChoice?.key === gitKey ? gitChoice.id : undefined
  const launchMachineName = start.input ? machines.find((machine) => machine.id === start.input?.machine)?.name ?? start.input.machine : machineName
  const startable = fromGithub
    ? Boolean(githubSelection.ready && place?.online && row)
    : Boolean(place?.online && row?.available)
  const account = accounts.data?.find((item) => item.harness === harnessId)
  const pastSessions = useQuery({
    queryKey: ["agent-sessions", place?.machine, row?.directory, harnessId, modeValue, explicit],
    queryFn: async () => {
      const body = await api<{ sessions: AgentSession[] }>("/api/agent-sessions", {
        machine: place!.machine,
        query: { directory: row!.directory, harness: harnessId, mode: modeValue, ...(explicit && { explicit: "1" }) },
      })
      return body.sessions ?? []
    },
    enabled: !fromGithub && folderReady && view === "chat" && startable && account?.installed !== false && (registered || Boolean(row?.launches.length)),
    refetchOnWindowFocus: !explicit,
    refetchOnReconnect: !explicit,
    retry: false,
  })
  const resumeConversation = resuming ? pastSessions.data?.find((item) => item.id === resumeId) : undefined
  const resumeTitle = resumeConversation?.title?.trim() || resumeConversation?.id

  // The legacy endpoint supplies worktrees for gateways that predate project checkouts.
  const worktrees = useQuery({
    ...worktreesQuery(place?.machine ?? "", explicit && summary?.details_deferred ? row?.directory : undefined),
    enabled: folderReady && Boolean(place?.online && row?.available && !place.checkout && row.git),
  })
  const worktreesNeedUpdate = routeMissing(worktrees.error)
  const legacyWorktrees = row && place && !place.checkout ? (worktrees.data?.worktrees ?? [])
    .filter((item) => !item.orphaned && item.branch && worktreeFolderInProject(item, row.directory)).map((item): ProjectPlace => ({
      ...place, key: placeKey(place.machine, item.path), row: stubRow(item.path),
      checkout: { directory: item.path, kind: "worktree", branch: item.branch, sessions: item.sessions.length, main: row.directory, agentpack_worktree: true },
    })) : []
  const [legacyPlace, setLegacyPlace] = useState<ProjectPlace>()
  const continued = legacyWorktrees.find((item) => item.key === legacyPlace?.key)
  const canWorktree = !continued && !resuming && place?.checkout?.kind !== "worktree" && Boolean(place?.checkout ? place.checkout.branch || row?.git?.head : row?.git?.head && worktrees.data?.git)
  const createsWorktree = canWorktree && newWorktree
  const dirty = row?.git?.dirty ?? place?.checkout?.dirty ?? 0

  const worktreeError = start.input?.worktree && start.error instanceof ApiError && start.error.status === 422 ? start.error.message : undefined
  useEffect(() => {
    if (worktreeError) worktreeControl.current?.focus()
  }, [worktreeError])
  const unavailable = account?.installed === false
  const mutable = !start.isPending && !start.outcomeUnknown
  const chatUnavailableHint = chatUnavailableReason(pastSessions.error, machineName)
  const snapshotEnabled = folderReady && view === "chat" && startable && !unavailable && !chatUnavailableHint && Boolean(place?.machine && row?.directory && harnessId)
  const snapshotQuery = useQuery({
    ...agentSnapshotQuery(
      place?.machine ?? "",
      row ? { directory: row.directory, harness: harnessId, mode: modeValue } : undefined,
      { modelFallback: true },
    ),
    enabled: snapshotEnabled,
  })
  const activeSnapshot = snapshotEnabled ? snapshotQuery.data : undefined
  const configOptions = parseConfigOptions(activeSnapshot?.config).filter((option) => option.type === "select")
  const modelOption = configOptions.find((option) => configRole(option) === "model")
  const effortOption = configOptions.find((option) => configRole(option) === "effort")
  const optionScope = place && row ? `${place.machine}\0${row.directory}\0${harnessId}\0${modeValue}` : ""
  const pickedModel = optionScope ? modelPicks[optionScope] : undefined
  const pickedEffort = optionScope ? effortPicks[optionScope] : undefined
  const chosenModel = pickedModel && modelOption?.items.some((item) => item.value === pickedModel && !item.disabledReason) ? pickedModel : modelOption?.items.find((item) => item.label === own?.model)?.value
  const chosenEffort = pickedEffort && effortOption?.items.some((item) => item.value === pickedEffort && !item.disabledReason) ? pickedEffort : undefined
  const rawCommands = activeSnapshot?.commands?.availableCommands ?? []
  const caretAt = caret?.draft === prompt ? caret.at : prompt.length
  const beforeCaret = prompt.slice(0, caretAt)
  const slashHints = view === "chat" ? filterSlashHints(beforeCaret, rawCommands, { includeGateway: false }) : []
  const fileDirectory = resumeConversation?.cwd || continued?.row.directory || row?.directory || ""
  const atActive = view === "chat" && atQuery(beforeCaret) !== undefined && slashHints.length === 0
  const projectFiles = useQuery({
    ...projectFilesQuery(place?.machine ?? "", fileDirectory),
    enabled: folderReady && startable && atActive && !hintsClosed && Boolean(place?.machine && fileDirectory),
  })
  const atHints = atActive ? filterAtHints(beforeCaret, projectFiles.data?.files ?? []) : []
  const composerHints = hintsClosed ? [] : slashHints.length > 0 ? slashHints : atHints
  const hintTitle = slashHints.length > 0 ? "Commands" : "Project files"
  const activeHint = Math.min(hintIndex, Math.max(composerHints.length - 1, 0))
  const spans = view === "chat" && prompt.includes("/") ? commandSpans(prompt, rawCommands, { includeGateway: false }) : []

  function chooseProject(next: MergedProject) {
    setPickedGithub(null)
    setPicked(undefined)
    setSelectedProject(next.key)
    resetProject()
  }

  function chooseGithub(repo: GithubListedRepo) {
    setPickedGithub(repo)
    setPicked(undefined)
    setSelectedProject(null)
    resetProject()
  }

  function pickFolder(machine: string, row: ProjectRow) {
    setPickedGithub(null)
    resetProject()
    setSelectedProject(null)
    setPicked({ machine, row, browsed: true })
    setProjectOpen(false)
    setBrowseFolders(false)
  }

  function resetProject() {
    githubSelection.resetBranch()
    setNewWorktree(false)
    setLegacyPlace(undefined)
    setChosenPlace(null)
    setHarness(null)
    setMode(null)
    setResumeId("")
    if (!start.outcomeUnknown) start.reset()
  }

  // The agent stays as chosen; mode and conversation belong to the folder on that machine.
  function choosePlace(next: string) {
    if (next.startsWith("browse:")) {
      setBrowseOn(next.slice("browse:".length))
      setFolderPath("~/")
      setBrowseFolders(true)
      setProjectOpen(true)
      setSelectedProject(project?.key ?? null)
      setPicked(undefined)
      resetProject()
      return
    }
    setPicked(undefined)
    setBrowseFolders(false)
    setChosenPlace(next)
    githubSelection.resetBranch()
    setNewWorktree(false)
    setLegacyPlace(undefined)
    setMode(null)
    setResumeId("")
    start.reset()
  }

  function pickHint(hint: ComposerHint) {
    setHintIndex(0)
    const head = applyHint(beforeCaret, hint)
    const tail = prompt.slice(caretAt)
    const next = head + (tail.startsWith(" ") ? tail.slice(1) : tail)
    setPrompt(next)
    setCaret({ draft: next, at: head.length })
    requestAnimationFrame(() => {
      promptRef.current?.focus()
      promptRef.current?.setSelectionRange(head.length, head.length)
    })
  }

  async function attachFiles(files: File[]) {
    if (view !== "chat" || !row || !mutable || reading || files.length === 0) return
    start.reset()
    setImageError(undefined)
    const bytes = [...images, ...files].reduce((sum, item) => sum + item.size, 0)
    if (images.length + files.length > maxImages || bytes > maxImageBytes) {
      setImageError("Attach up to 32 files, 20 MiB in total.")
      return
    }
    setReading(true)
    for (const file of files) {
      await readAttachment(file).then(
        (image) => setImages((current) => [...current, image]),
        () => setImageError(`Couldn't read ${file.name}.`),
      )
    }
    setReading(false)
  }

  function removeImage(image: SheetImage) {
    revokePreview(image.previewUrl)
    setImages((current) => current.filter((item) => item !== image))
    setImageError(undefined)
    start.reset()
  }

  function launch(sendOnResume = false) {
    if (blocked || (sendOnResume && !(resumeConversation && hasMessage)) || !place || !row) return
    if (fromGithub && !githubSelection.start) return
    start.mutate({
      machine: place.machine,
      directory: resumeConversation?.cwd || row.directory,
      harness: harnessId,
      mode: modeValue,
      view,
      agentSessionId: resumeConversation?.id,
      // A personal agent's instructions lead its first message.
      prompt: view !== "chat" ? undefined : own?.instructions && prompt.trim() && !resuming ? `${own.instructions}\n\n${prompt}` : prompt,
      images: view === "chat" && images.length > 0 ? images.map(({ name, width, height, data }) => ({ name, width, height, data })) : undefined,
      sendOnResume,
      crew: own?.id,
      model: view === "chat" ? chosenModel : undefined,
      effort: view === "chat" ? chosenEffort : undefined,
      worktree: resuming ? undefined : continued?.row.directory ?? (createsWorktree ? "new" : undefined),
      carry: createsWorktree && dirty > 0 && carry,
      gitIdentity: gitPick === MACHINE ? "" : gitPick,
      ...(fromGithub && githubSelection.start ? { github: githubSelection.start } : {}),
    })
  }

  // With a message typed, resuming sends it.
  const [tried, setTried] = useState(false)
  function submit(event: FormEvent) {
    event.preventDefault()
    if (empty) return setTried(true)
    launch(resuming && hasMessage)
  }

  // One reason at a time, most blocking first.
  const placeError = placeQuery?.error
  let hint: string | undefined
  if (online.length === 0) hint = "No machine is online."
  else if (place && !place.online) hint = `${machineName} is offline. Choose another machine for ${project?.name}.`
  else if (row && !row.available) hint = `${row.unavailable_reason || "This folder is missing"} on ${machineName}. Choose another machine.`
  else if (placeQuery?.needsUpdate && !picked) hint = `Update Agentpack on ${machineName} to see its projects.`
  else if (placeError && !picked) hint = `Couldn't load projects from ${machineName}: ${placeError.message}`
  else if (!browsing && !projectQueries.firstLoadPending && listTotal === 0 && !row) hint = "Open a folder to start a session."
  else if (unavailable) hint = `${harnessName(harnessId)} is not installed on ${machineName}. Choose an installed agent.`
  else if (chatUnavailableHint) hint = chatUnavailableHint
  else if (view === "chat" && pastSessions.error && !signInError(pastSessions.error)) hint = `Couldn't load conversations: ${(pastSessions.error as Error).message}`
  const hasMessage = prompt.trim() !== "" || images.length > 0
  const empty = view === "chat" && !resuming && !fromGithub && !hasMessage
  const blocked = !mutable || reading || browser.creation.isPending || accounts.isLoading || unavailable || !startable ||
    (!fromGithub && browsing && !picked?.browsed) ||
    (resuming && !resumeConversation) || (view === "chat" && Boolean(chatUnavailableHint))

  const projectItems: Choice[] = [
    ...shown.map((item) => ({ value: item.key, label: item.name, detail: projectLocation(item, machineFilter) })),
    ...githubRepos.map((repo) => ({ value: `gh:${repoKey(repo)}`, label: repo.name, detail: `GitHub · ${repo.owner}` })),
  ]
  const projectName = pickedGithub?.name ?? project?.name ?? "a folder"

  const destinations = [
    ...availablePlaces.filter((entry) => entry.checkout?.kind !== "worktree").map((entry) => ({
      value: entry.key, label: placeLabel(entry, availablePlaces), disabled: !canStart(entry),
    })),
    ...machines.filter((machine) =>
      machine.id === targetMachine || (machine.online &&
        (pickedGithub || !availablePlaces.some((entry) => entry.machine === machine.id && canStart(entry)))),
    ).map((machine) => ({
      value: `${pickedGithub || cloneRepo ? "clone" : "browse"}:${machine.id}`,
      label: machine.name,
      detail: pickedGithub ? undefined : cloneRepo ? "Clone from GitHub" : "Browse for a folder",
      disabled: !machine.online,
    })),
  ]

  // Other checkouts of this project on this machine, plus a new worktree.
  const checkouts = [...availablePlaces.filter((entry) => entry.machine === place?.machine && entry.checkout), ...legacyWorktrees]
  const checkoutName = (entry: ProjectPlace) => entry.checkout?.branch || basename(entry.row.directory)
  const branch = createsWorktree ? "new worktree" : continued ? checkoutName(continued) : row?.git?.branch || place?.checkout?.branch
  function chooseCheckout(key: string) {
    if (key === "new") {
      setResume(false)
      setLegacyPlace(undefined)
      setNewWorktree(true)
      return
    }
    const entry = checkouts.find((item) => item.key === key)
    if (!entry) return
    const legacy = legacyWorktrees.includes(entry)
    if (project) setSelectedProject(project.key)
    choosePlace(legacy ? availablePlaces.find((item) => item.row.directory === entry.checkout?.main && item.machine === entry.machine)?.key ?? entry.key : entry.key)
    if (legacy) setLegacyPlace(entry)
  }

  const option = (label: string, current: NonNullable<typeof modelOption>, chosen: string | undefined, set: typeof setModelPicks) => (
    <Picker label={label} className={cn(quiet, underlined)} value={current.items.find((item) => item.value === (chosen ?? current.value))?.label ?? label} current={chosen ?? automaticChoice}
      items={launchChoices(current, label)} onPick={(value) => {
        if (optionScope) set((picks) => ({ ...picks, [optionScope]: value }))
        start.reset()
      }} />
  )

  const startLabel = fromGithub && !resuming && !hasMessage && view === "chat"
    ? githubStartLabel(githubSelection.checkout?.reuse)
    : resuming ? hasMessage ? "Resume and send" : "Resume" : view === "terminal" ? "Open terminal" : "Start"

  return (
    <div data-motion="pane" className="h-full min-h-0 flex-1 overflow-y-auto bg-(--bg)"
      onKeyDown={(event) => { if (event.key === "Escape" && !event.defaultPrevented && !projectOpen) onClose?.() }}>
      <form
        aria-label="New chat"
        onSubmit={submit}
        onDragOver={(event) => { if (event.dataTransfer.types.includes("Files")) event.preventDefault() }}
        onDrop={(event) => {
          if (!event.dataTransfer.types.includes("Files")) return
          event.preventDefault()
          void attachFiles(Array.from(event.dataTransfer.files))
        }}
        className={cn(pane, "gap-(--s6) max-[760px]:pt-[max(var(--s5),var(--safe-t))]!")}
      >
        {isPhone && onClose && <button type="button" onClick={onClose} className="-mb-(--s4) inline-flex min-h-(--ctl) items-center self-start text-(length:--t-body) font-bold">‹ Build</button>}
        <div className="flex items-baseline justify-between gap-(--s4)">
          <h1 className={hero}>New chat</h1>
          {!isPhone && onClose && <button type="button" onClick={onClose} className={quiet}>Close</button>}
        </div>
        <fieldset disabled={!mutable} className="m-0 min-w-0 border-0 p-0 text-[20px] leading-[1.7] tracking-[-0.015em] text-(--text2) [&_button]:text-(--text)">
          <span data-ui="sidebar.pick-project">In{" "}
            <Picker label="Project" className={pick} value={projectName} current={project?.key} items={projectItems}
              open={projectOpen} onOpenChange={(open) => { setProjectOpen(open); if (!open) { setBrowseFolders(false); setQuery("") } }}
              search={query} onSearch={(value) => {
                // A path switches the same field to folder browsing.
                if (browserMachine && isFolderPath(value)) {
                  setFolderPath(value)
                  setBrowseFolders(true)
                  return
                }
                setQuery(value)
              }}
              onPick={(key) => {
                setQuery("")
                const repo = githubRepos.find((item) => `gh:${repoKey(item)}` === key)
                if (repo) return chooseGithub(repo)
                const next = shown.find((item) => item.key === key)
                if (next) chooseProject(next)
              }}
              foot={browserMachine ? [{ label: "Browse folders…", onClick: () => setBrowseFolders(true) }] : []}
              panel={browsing ? (
                <FolderBrowser query={folderPath} browser={browser} pick={pickFolder} setBrowsing={setBrowseFolders} machines={online}
                  setQuery={(path) => { setFolderPath(path); if (picked?.browsed) setPicked(undefined) }}
                  onMachine={(id) => { setFolderPath("~/"); setBrowseOn(id) }} />
              ) : undefined} />
          </span>
          {(machines.length > 1 || fromGithub) && <span>{" "}on{" "}
            {destinations.length > 1 || fromGithub ? (
              <Picker label="Machine" className={pick} value={fromGithub ? githubMachine?.name ?? "a machine" : machineName}
                current={fromGithub ? `clone:${githubMachine?.id}` : place?.key} items={destinations}
                onPick={(next) => { if (project) setSelectedProject(project.key); choosePlace(next) }} />
            ) : <span className="text-(--text)">{machineName}</span>}
          </span>}
          <span data-ui="sidebar.pick-agent">{" "}with{" "}
            <Picker label="Agent" className={pick} value={own?.name ?? (view === "terminal" ? `${harnessName(harnessId)} in a terminal` : harnessName(harnessId))} current={own ? `own:${own.id}` : harnessId}
              shown={20} items={[
                ...crew.agents.map((agent) => ({ value: `own:${agent.id}`, label: agent.name, detail: agent.job, icon: <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={20} /> })),
                ...agentIds.filter((id) => !accounts.data?.some((entry) => entry.harness === id && !entry.installed)).map((id) => ({ value: id, label: harnessName(id), icon: <Crew {...(MASCOTS[id] ?? MASCOTS.claude!)} harness={id} size={20} /> })),
              ]}
              onPick={(id) => {
                const agent = id.startsWith("own:") ? id.slice(4) : undefined
                setOwnId(agent)
                setHarness(agent ? null : id)
                setResumeId("")
              }}
              foot={[...(crew.available ? [{ label: crew.agents.length ? "New agent…" : "Create an agent", onClick: () => void navigate({ to: "/agents/crew/$id", params: { id: "new" } }) }] : []), ...(view === "terminal" && chatUnavailableHint ? [] : [{
                label: view === "chat" ? "Open in a terminal instead" : "Open as a chat instead",
                close: true,
                onClick: () => { setView(view === "chat" ? "terminal" : "chat"); start.reset() },
              }])]} />
          </span>
        </fieldset>

        {fromGithub && githubRepo && (
          <GithubSourceDetail repo={githubRepo} accounts={githubAccounts.accounts} selection={githubSelection} disabled={!mutable} />
        )}

        {Boolean(place && row) && (
          <fieldset disabled={!mutable} className="m-0 flex min-w-0 flex-col border-0 p-0">
            {view === "chat" && (
              <div className="relative flex min-w-0 flex-col border-b-2 border-(--edge) bg-(--surface) focus-within:shadow-[0_1px_0_var(--ring)]">
                {spans.some((span) => span.command) && (
                  <div ref={backdropRef} aria-hidden className="pointer-events-none absolute inset-0 overflow-hidden p-(--s4) text-(length:--t-body) wrap-break-word whitespace-pre-wrap text-transparent">
                    {spans.map((span, index) => span.command ? <mark key={index} data-command className="bg-(--press) text-transparent">{span.text}</mark> : span.text)}{" "}
                  </div>
                )}
                <textarea
                  ref={promptRef}
                  autoFocus
                  aria-label={resuming ? "Message to send after resuming" : "First message"}
                  rows={3}
                  value={prompt}
                  aria-controls={composerHints.length > 0 ? hintsId : undefined}
                  aria-activedescendant={composerHints.length > 0 ? `${hintsId}-${activeHint}` : undefined}
                  onScroll={(event) => { if (backdropRef.current) backdropRef.current.scrollTop = event.currentTarget.scrollTop }}
                  onSelect={(event) => setCaret({ draft: event.currentTarget.value, at: event.currentTarget.selectionStart })}
                  onBlur={() => setHintsClosed(true)}
                  onPaste={(event) => {
                    const files = filesFromClipboard(event.clipboardData)
                    if (files.length > 0) {
                      event.preventDefault()
                      void attachFiles(files)
                    }
                  }}
                  onChange={(event) => {
                    setPrompt(event.currentTarget.value)
                    onPrompt?.(event.currentTarget.value)
                    setCaret({ draft: event.currentTarget.value, at: event.currentTarget.selectionStart })
                    setHintIndex(0)
                    setHintsClosed(false)
                  }}
                  onKeyDown={(event) => {
                    if (event.nativeEvent.isComposing || event.keyCode === 229) return
                    const plain = !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey
                    if (composerHints.length > 0) {
                      const move = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
                      if (plain && move) {
                        event.preventDefault()
                        setHintIndex(moveHint(activeHint, move, composerHints.length))
                        return
                      }
                      if (plain && (event.key === "Tab" || event.key === "Enter")) {
                        event.preventDefault()
                        pickHint(composerHints[activeHint]!)
                        return
                      }
                      if (event.key === "Escape") {
                        event.preventDefault()
                        event.stopPropagation()
                        setHintsClosed(true)
                        return
                      }
                    }
                    // Enter starts; a phone keyboard's Return stays a new line.
                    if (event.key === "Enter" && !event.shiftKey && !event.altKey && (!isPhone || event.metaKey || event.ctrlKey)) {
                      event.preventDefault()
                      event.currentTarget.form?.requestSubmit()
                    }
                  }}
                  placeholder={resuming ? "Message (optional)" : "Message"}
                  className="relative block field-sizing-content max-h-[40dvh] min-h-[118px] w-full resize-none bg-transparent p-(--s4) text-(length:--t-chat) outline-none placeholder:text-(--text2)"
                />
                <ComposerHintsMenu id={hintsId} placement="below" activeIndex={activeHint} title={hintTitle} hints={composerHints} onPick={pickHint}
                  query={slashQuery(beforeCaret)?.query ?? ""} agentName={harnessName(harnessId)} />
              </div>
            )}
            {view === "chat" && images.length > 0 && (
              <div className="flex max-h-[30dvh] min-w-0 flex-col gap-(--s2) overflow-y-auto pt-(--s3)">
                {images.map((image, index) => (
                  <AttachmentRow key={index} name={image.name} previewUrl={image.previewUrl} disabled={!mutable} onRemove={() => removeImage(image)} />
                ))}
              </div>
            )}
            {view === "chat" && imageError && <FieldError className="pt-(--s2)">{imageError}</FieldError>}
            <div className="flex min-w-0 items-center gap-(--s4) pt-(--s4)">
              <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-(--s4)">
                {view === "chat" && <>
                  <input ref={fileRef} type="file" multiple className="hidden" onChange={(event) => {
                    const files = Array.from(event.currentTarget.files ?? [])
                    event.currentTarget.value = ""
                    void attachFiles(files)
                  }} />
                  <button type="button" aria-label="Attach files" disabled={reading} onClick={() => fileRef.current?.click()} className={quiet}>Attach</button>
                  {modelOption && option("Model", modelOption, chosenModel, setModelPicks)}
                  {effortOption && option("Reasoning", effortOption, chosenEffort, setEffortPicks)}
                </>}
                {modes.length > 1 && (
                  <Picker label="Mode" className={cn(quiet, underlined)} value={modeValue === "default" ? "Default mode" : modeValue} current={modeValue}
                    items={modes.map((name) => ({ value: name, label: name === "default" ? "Default mode" : name }))}
                    onPick={(value) => { setMode(value); setResumeId("") }} />
                )}
                {branch && (canWorktree || checkouts.length > 1) && (
                  <Picker label="Branch" className={cn(quiet, underlined)} value={branch} current={createsWorktree ? "new" : continued?.key ?? place?.key}
                    items={[...checkouts.map((entry) => ({ value: entry.key, label: checkoutName(entry) })), ...(canWorktree ? [{ value: "new", label: "New worktree" }] : [])]}
                    onPick={chooseCheckout} />
                )}
                {!resuming && place && row && (
                  <SessionGitSelect key={`${place.machine}:${row.directory}`} machine={place.machine} directory={row.directory} value={gitPick} onChange={(id) => { setGitChoice({ key: gitKey, id }); start.reset() }}
                    onProject={() => void navigate({ to: "/sessions/project/$machine/$folder", params: { machine: place.machine, folder: row.directory } })} />
                )}
                {view === "chat" && (resuming
                  ? <button type="button" className={quiet} onClick={() => { setResume(false); setResumeId("") }}>Start fresh instead</button>
                  : (pastSessions.data?.length ?? 0) > 0 && <button type="button" className={quiet} onClick={() => setResume(true)}>Resume</button>)}
              </div>
              {!start.isPending && !start.outcomeUnknown && !blocked && resuming && hasMessage && (
                <button type="button" className={quiet} onClick={() => launch()}>Resume only</button>
              )}
              {!start.isPending && !start.outcomeUnknown && !blocked && (
                <button type="submit" data-ui="sidebar.start-chat" aria-disabled={empty} className={primary}>{startLabel}</button>
              )}
            </div>
          </fieldset>
        )}

        <div className={cn(meta, "flex flex-col gap-(--s2) empty:hidden")}>
          {createsWorktree && (
            <p className="flex flex-wrap items-center gap-x-(--s3)">
              <span>{view === "chat" && prompt.trim() ? `New branch ${branchName}.` : "A new branch, named after your first message."}</span>
              {dirty > 0 && (
                <label className="flex min-h-(--ctl) items-center gap-(--s2)">
                  <input type="checkbox" checked={carry} onChange={(event) => setCarry(event.currentTarget.checked)} className="accent-(--text)" />
                  {`Bring ${plural(dirty, "uncommitted change")}`}
                </label>
              )}
            </p>
          )}
          {continued && <p>{"Shares " + continued.checkout?.branch + " with " + plural(continued.checkout?.sessions ?? 0, "other chat") + "."}</p>}
          {place && account?.installed && !account.signedIn && !account.checkRequired && (
            <p className="flex flex-wrap items-center gap-x-(--s3)">
              <span>{`${harnessName(harnessId)} isn't signed in on ${machineName}.`}</span>
              {account.methods.length > 0 && <button type="button" onClick={() => setSignInTarget({ machine: place.machine, name: machineName, account })} className={word}>Sign in…</button>}
            </p>
          )}
          {worktreeError && <div ref={worktreeControl} tabIndex={-1}><FieldError id={worktreeErrorId}>{worktreeError}</FieldError></div>}
          {worktreesNeedUpdate && row?.git && <p>Update agentpack on {machineName} to manage worktrees.</p>}
          {tried && empty && <p role="status">Write a message first.</p>}
          {hint && <p className="wrap-anywhere">{hint}</p>}
          {start.isPending && <p role="status">Starting on {launchMachineName}…</p>}
          {start.outcomeUnknown && !start.isPending && <>
            <FieldError>Launch outcome unknown. The chat may have started.</FieldError>
            {check.data === false && <p role="status">No matching chat yet. Check again before starting another.</p>}
            {check.error && <FieldError>{errorText(check.error)}</FieldError>}
            <button type="button" disabled={check.isPending} onClick={() => check.mutate()} className={word}>Check {launchMachineName}</button>
          </>}
          {start.error && !start.outcomeUnknown && !worktreeError && <FieldError>{start.needsTerminalUpdate
            ? `Needs update · Install a newer agentpack on ${machineName} to launch a terminal.`
            : start.needsImagesUpdate
              ? `Needs update · Install a newer agentpack on ${machineName} to attach files, or remove them.`
              : start.error.message}</FieldError>}
        </div>

        {resuming && (
          <section aria-label="Past conversations" className="flex min-w-0 flex-col">
            {pastSessions.isLoading ? <p role="status" className={meta}>Loading conversations…</p>
              : pastSessions.data?.length ? (
                <ul className="max-h-72 overflow-y-auto">
                  {pastSessions.data.map((item) => (
                    <li key={item.id}>
                      <button type="button" aria-pressed={resumeId === item.id} onClick={() => setResumeId(item.id)}
                        className="flex min-h-(--ctl) w-full cursor-pointer items-center border-l-[3px] border-transparent pl-(--s3) text-left hover:bg-(--press) aria-pressed:border-(--text) aria-pressed:font-semibold">
                        <span className="truncate">{item.title?.trim() || item.id}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : <p className={meta}>{signInError(pastSessions.error) ? "Sign in to list past conversations." : pastSessions.isError ? "Past conversations are unavailable." : "Nothing to resume here."}</p>}
          </section>
        )}
      </form>
      {signInTarget && (
        <Sheet open onOpenChange={(open) => { if (!open) setSignInTarget(undefined) }}>
          <SheetContent>
            <SheetTitle>Sign in to {harnessName(signInTarget.account.harness)}</SheetTitle>
            <SheetDescription>Agent on {signInTarget.name}</SheetDescription>
            <Suspense fallback={null}>
              <AgentSignIn machine={signInTarget.machine} machineName={signInTarget.name} harness={signInTarget.account.harness}
                methods={signInTarget.account.methods}
                onSignedIn={() => {
                  if (startable && (registered || row?.launches.length)) void pastSessions.refetch()
                }} />
            </Suspense>
            <SheetActions cancelLabel="Back">{null}</SheetActions>
          </SheetContent>
        </Sheet>
      )}
    </div>
  )
}
