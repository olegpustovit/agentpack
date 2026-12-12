import { useEffect, useEffectEvent, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode, useLayoutEffect } from "react"
import { flipList } from "@/motion"
import { Link, useNavigate, useParams, useRouter, useSearch } from "@tanstack/react-router"
import { ColumnHead, headWord } from "@/features/shell/column-head"
import { rememberSession } from "@/features/shell/views"
import { terminalPool } from "@/features/terminal/pool"
import { useQueryClient } from "@tanstack/react-query"
import { contextActions, copyAction } from "@/components/kit/context-actions"
import { useMachineQueries } from "@/features/machines/queries"
import { newSessionActions, type LaunchKind, type RowActions } from "./context-actions"
import { RowSkeleton } from "@/components/kit/feedback"
import { LOCAL, traceOf } from "@/lib/api"
import { cn } from "@/lib/utils"
import { label } from "./galley"
import { projectPage, usePendingSessionMoves, useSessionCommands } from "./actions"
import { projectDirectory } from "./git"
import { buildList, rowKey, type Family, type ListedSession } from "./group"
import { matchesFind, OlderChats } from "./history"
import { PendingInstalls } from "./pending-installs"
import { projectsQuery, sessionsQuery, useListedSessions } from "./queries"
import { mergeProjects, sessionRules } from "./rules"
import { SessionActionAlert } from "./session-action-alert"
import { SessionRow } from "./session-row"
import { RowSheet, type SheetState } from "./session-sheets"
import { sessionGlyphState } from "./session-status"

type Confirm = { kind: "stop" | "restart" | "close"; rows: ListedSession[] }

const isMac = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform)

const SHOWN = 7
// No end padding: a folded count lines up with the rows' count words.
const heading = cn(label, "ps-(--s5) pt-(--s4) max-[760px]:ps-(--margin)")
const FOLDED_KEY = "agentpack.build.folded"
// A phone unmounts the list behind a chat; coming back restores the query, open family and scroll.
const kept: { find: string | null; open?: string; strays: boolean; scroll: number } = { find: null, strays: true, scroll: 0 }
function keep(patch: Partial<typeof kept>) {
  Object.assign(kept, patch)
}

function readFolded(): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(FOLDED_KEY) ?? "[]")
    return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []
  } catch {
    return []
  }
}

export function SessionList() {
  const { machines, queries, sessions: stored } = useListedSessions()
  const { byMachine: projectRows } = useMachineQueries(projectsQuery)
  const moves = usePendingSessionMoves()
  const moveByID = new Map(moves.map((item) => [item.row.id, item]))
  const sessions = stored.map((row): ListedSession => {
    const move = moveByID.get(row.id)
    return move ? { ...row, machine: move.to, machineName: move.machineName, pendingIntents: { ...row.pendingIntents, state: move.id } } : row
  })
  const params = useParams({ strict: false })
  const navigate = useNavigate()
  const router = useRouter()
  const queryClient = useQueryClient()
  const search = useSearch({ strict: false }) as { q?: string; on?: string; new?: string }
  const [find, setFindState] = useState<string | null>(search.q ?? kept.find)
  const [open, setOpenState] = useState(kept.open)
  const [showAll, setShowAll] = useState<string>()
  const [folded, setFolded] = useState(readFolded)
  const [strays, setStraysState] = useState(kept.strays)
  const nav = useRef<HTMLElement>(null)
  useEffect(() => {
    if (nav.current) nav.current.scrollTop = kept.scroll
  }, [])
  function setFind(next: string | null) {
    keep({ find: next })
    setFindState(next)
  }
  function setOpen(next: string | undefined) {
    keep({ open: next })
    setOpenState(next)
    setShowAll(undefined)
  }
  function setStrays(next: boolean) {
    keep({ strays: next })
    setStraysState(next)
  }
  function toggleFold(key: string) {
    const next = folded.includes(key) ? folded.filter((item) => item !== key) : [...folded, key]
    setFolded(next)
    try {
      localStorage.setItem(FOLDED_KEY, JSON.stringify(next))
    } catch {
      // Folds just reset on reload.
    }
  }
  const [sheet, setSheet] = useState<SheetState | null>(null)
  const [renamingKey, setRenamingKey] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<Confirm | null>(null)
  const [stopping, setStopping] = useState<ReadonlySet<string>>(new Set())
  // Shift-click or Shift+arrow picks a range of rows for one Close.
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set())
  const [anchor, setAnchor] = useState<string | undefined>(undefined)
  const commands = useSessionCommands()
  // New chat covers the route's chat, so no row is selected then.
  const routeKey = search.new !== "1" && params.machine && params.sessionId ? `${params.machine}:${params.sessionId}` : undefined

  const list = buildList(sessions)
  const query = find?.trim() ?? ""
  const busy = (session: ListedSession) => ["needsYou", "running", "starting"].includes(sessionGlyphState(session))
  const listed = (session: ListedSession) => (!search.on || session.machine === search.on)
  // What a family shows now: while finding, only matches (closed ones too, as History); otherwise open
  // roots, and a closed root while one of its chats still works. A hit inside a family opens it.
  type Shown = { family: Family; chats: Family["chats"]; open: boolean }
  function show(family: Family): Shown | undefined {
    const chats = family.chats.filter((chat) => listed(chat.session) && (query || !chat.session.closed_at))
    // The machine filter keeps a root from elsewhere while it holds chats on that machine.
    if (!listed(family.root) && !chats.length) return undefined
    if (query) {
      const hits = chats.filter((chat) => matchesFind(chat.session, query, family.root))
      return hits.length || matchesFind(family.root, query) ? { family, chats: hits.length ? hits : chats, open: hits.length > 0 } : undefined
    }
    if (family.root.closed_at && !chats.some((chat) => busy(chat.session))) return undefined
    return { family, chats, open: open === rowKey(family.root) || !listed(family.root) }
  }
  const projects = list.projects.map((project) => ({ ...project, shown: project.families.flatMap((family) => show(family) ?? []) })).filter((project) => project.shown.length)
  const stray = list.strays.flatMap((family) => show(family) ?? [])
  const waiting = sessions.filter((session) => listed(session) && !session.closed_at && sessionGlyphState(session) === "needsYou")
  const titleOf = (session: ListedSession) => list.families.get(session.id)?.title ?? list.families.get(list.rootOf.get(session.id)?.id ?? "")?.chats.find((chat) => chat.session === session)?.title ?? session.title ?? ""
  const visible = [...projects.flatMap((project) => project.shown), ...stray]
  const byKey = new Map(sessions.map((session) => [rowKey(session), session]))
  // The open chat is the tab stop, or its root while its family is closed.
  const routeRow = routeKey ? byKey.get(routeKey) : undefined
  const routeRoot = routeRow && list.rootOf.get(routeRow.id)
  const tabStop = routeRoot && !query && open !== rowKey(routeRoot) ? rowKey(routeRoot) : routeRow ? routeKey : visible[0] && rowKey(visible[0].family.root)

  function openNew(launch: LaunchKind, place?: { machine: string; folder: string }) {
    void navigate({ to: '/sessions', search: (prev) => ({ ...prev, new: '1', launch, with: undefined, machine: place?.machine, folder: place?.folder }) })
  }

  function openRow(row: ListedSession, replace = false) {
    void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: row.machine, sessionId: row.id }, search: (prev: Record<string, unknown>) => ({ ...prev, sub: undefined }), replace })
  }

  function closeRows(targets: ListedSession[]) {
    const keys = new Set(targets.map(rowKey))
    if (routeKey && keys.has(routeKey)) {
      const next = visible.map((entry) => entry.family.root).find((other) => !other.closed_at && !keys.has(rowKey(other)))
      if (next) openRow(next, true)
      else void navigate({ to: "/sessions", search: true, replace: true })
    }
    setPicked(new Set())
    void commands.close(targets)
  }

  // Close acts on the picked rows when the row is one of them. Closing stops a busy agent first, so that
  // case is reviewed; idle chats close at once and can be undone.
  function requestClose(row: ListedSession) {
    const targets = picked.has(rowKey(row)) ? [...picked].flatMap((key) => byKey.get(key) ?? []).filter((other) => sessionRules(other).close) : [row]
    if (targets.some((target) => sessionRules(target).busy)) setConfirm({ kind: "close", rows: targets })
    else closeRows(targets)
  }

  const onCloseShortcut = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if ((event.key !== "Backspace" && event.key !== "Delete") || !(isMac ? event.metaKey : event.ctrlKey) ||
        event.altKey || event.shiftKey || event.isComposing || event.repeat || event.defaultPrevented) return
    if (confirm || (event.target instanceof Element && event.target.closest('[role="dialog"], [role="alertdialog"], [role="menu"]'))) return
    const focused = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-row-key]") : undefined
    const row = focused && nav.current?.contains(focused) ? byKey.get(focused.dataset.rowKey ?? "") : routeRow
    if (!row || !sessionRules(row).close) return
    event.preventDefault()
    event.stopPropagation()
    requestClose(row)
  })
  useEffect(() => {
    window.addEventListener("keydown", onCloseShortcut, true)
    return () => window.removeEventListener("keydown", onCloseShortcut, true)
  }, [])

  useLayoutEffect(() => flipList(nav.current), [])

  // Ranges follow the rows as shown, families included.
  function pickTo(key: string, origin = anchor ?? routeKey) {
    const keys = Array.from(nav.current?.querySelectorAll<HTMLElement>("[data-row-key]") ?? [], (element) => element.dataset.rowKey!)
    const from = origin ? keys.indexOf(origin) : -1
    const to = keys.indexOf(key)
    if (from < 0) setAnchor(key)
    setPicked(new Set(from < 0 ? [key] : keys.slice(Math.min(from, to), Math.max(from, to) + 1)))
  }

  function onClickCapture(event: MouseEvent<HTMLElement>) {
    const key = (event.target as HTMLElement).closest<HTMLElement>("[data-row-key]")?.dataset.rowKey
    if (!key) return
    if (event.shiftKey) {
      event.preventDefault()
      pickTo(key)
    } else {
      setPicked(new Set())
      setAnchor(key)
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    const elements = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("[data-row-key]"))
    const current = elements.indexOf(event.target as HTMLElement)
    const row = byKey.get((event.target as HTMLElement).dataset.rowKey ?? "")
    if (!row) return
    const family = list.families.get(row.id)?.chats.length ? row : list.rootOf.get(row.id)
    if (event.key === "Escape" && picked.size) {
      event.preventDefault()
      setPicked(new Set())
    } else if (event.key === "Enter") {
      event.preventDefault()
      ;(event.target as HTMLElement).blur()
      openRow(row)
      terminalPool.focus(row.machine, row.id)
    } else if (event.key === "F2" && sessionRules(row).rename) {
      event.preventDefault()
      setRenamingKey(rowKey(row))
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault()
      const next = Math.min(Math.max(current + (event.key === "ArrowDown" ? 1 : -1), 0), elements.length - 1)
      elements[next]?.focus()
      const target = byKey.get(elements[next]?.dataset.rowKey ?? "")
      if (!target) return
      if (event.shiftKey) {
        const origin = anchor ?? routeKey ?? rowKey(row)
        setAnchor(origin)
        pickTo(rowKey(target), origin)
      } else {
        setPicked(new Set())
        setAnchor(rowKey(target))
        if (!event.repeat) openRow(target, /^\/sessions\/[^/]+\/[^/]+/.test(router.history.location.pathname))
      }
    } else if ((event.key === "ArrowRight" || event.key === "ArrowLeft") && family) {
      event.preventDefault()
      const key = rowKey(family)
      setOpen(event.key === "ArrowRight" ? key : undefined)
      if (event.key === "ArrowLeft") requestAnimationFrame(() => nav.current?.querySelector<HTMLElement>(`[data-row-key="${key}"]`)?.focus())
    }
  }

  function actionsFor(row: ListedSession, selected: boolean): RowActions {
    return {
      rename: () => setRenamingKey(rowKey(row)),
      restart: () => setConfirm({ kind: "restart", rows: [row] }),
      stop: () => setConfirm({ kind: "stop", rows: [row] }),
      move: () => setSheet({ kind: "move", row }),
      close: () => requestClose(row),
      installPackage: () => void navigate(projectPage(row.machine, projectDirectory(row), true)),
      reconnect: () => {
        terminalPool.reconnect(row.machine, row.id)
        if (!selected) openRow(row)
      },
      closeTerminal: () => {
        if (selected) void navigate({ to: "/sessions", search: true }).then(() => {
          rememberSession(undefined)
          terminalPool.dispose(row.machine, row.id)
        })
      },
      projectSettings: () => void navigate(projectPage(row.machine, projectDirectory(row))),
      tools: () => void commands.setTools(row, !row.tools),
    }
  }

  function row(session: ListedSession, title: string, extra: Partial<Parameters<typeof SessionRow>[0]> = {}): ReactNode {
    const key = rowKey(session)
    return (
      <SessionRow
        key={key}
        session={session}
        title={title}
        selected={key === routeKey}
        picked={picked.size > 1 && picked.has(key)}
        tabStop={key === tabStop}
        stopping={stopping.has(key)}
        machine={session.machine === LOCAL ? undefined : session.machineName}
        actions={actionsFor(session, key === routeKey)}
        renaming={renamingKey === key}
        onRenameEnd={() => setRenamingKey(null)}
        {...extra}
      />
    )
  }

  function familyRows({ family, chats, open: isOpen }: Shown): ReactNode {
    const key = rowKey(family.root)
    const all = showAll === key || Boolean(query)
    // The open chat always stays in view.
    // Closed, a family still shows its working top-level starts: they are chats of their own, not helpers.
    // Open while helpers work, it shows only those; history waits behind Show more.
    const working = chats.some((chat) => busy(chat.session))
    const short = chats.filter((chat, index) => (working ? busy(chat.session) : index < SHOWN) || rowKey(chat.session) === routeKey)
    const listedChats = !isOpen ? chats.filter((chat) => !chat.session.parent_id && busy(chat.session)) : all ? chats : short
    return (
      <div key={key}>
        {row(family.root, family.title, {
          needsBelow: family.needsYou,
          family: chats.length ? { count: chats.length, open: isOpen, toggle: () => setOpen(isOpen ? undefined : key) } : undefined,
        })}
        {(isOpen || listedChats.length > 0) && (
          <div role="group" aria-label={`Chats started from ${family.title}`}>
            {listedChats.map((chat) => row(chat.session, chat.title, { via: chat.via ?? "", started: chat.started }))}
            {isOpen && !query && short.length < chats.length && (
              <button type="button" data-ui="row.family-more" aria-expanded={all} onClick={() => setShowAll(all ? undefined : key)}
                className="flex h-(--row-h) w-full items-center ps-(--s8) text-(length:--t-small) font-bold hover:bg-(--press) max-[760px]:ps-[calc(var(--margin)+var(--s5))]">
                {all ? "Show less" : `Show ${chats.length - short.length} more`}
              </button>
            )}
          </div>
        )}
      </div>
    )
  }

  function fold(text: string, expanded: boolean, toggle: () => void, count?: number, actions?: ReturnType<typeof contextActions>): ReactNode {
    return (
      <h2 className={heading}>
        <button type="button" aria-expanded={expanded} data-ui="heading.fold" onClick={toggle} {...actions} className="flex min-h-(--row-h) w-full items-center text-left hover:text-(--text)">
          <span className="min-w-0 flex-1 truncate">{text}</span>
          {count !== undefined && <span className="min-w-11 text-center tabular-nums">{count}</span>}
        </button>
      </h2>
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-col bg-(--bg)">
      <ColumnHead view="sessions" find={find} onFind={setFind} findLabel="Find a chat" findHint="Name, project, machine"
        create={<Link to="/sessions" search={(prev: Record<string, unknown>) => ({ ...prev, new: "1", launch: undefined, with: undefined, machine: undefined, folder: undefined })} {...contextActions(() => newSessionActions(mergeProjects(machines, Object.fromEntries(machines.map(({ id }) => [id, projectRows[id]?.data]))), openNew))} data-ui="sidebar.new-session" className={headWord}>New</Link>} />

      <nav ref={nav} aria-label="Chats" className="min-h-0 flex-1 overflow-y-auto pb-(--s6)" onKeyDown={onKeyDown} onClickCapture={onClickCapture}
        // Shift-click picks rows; without this it would also select their text.
        onMouseDown={(event) => { if (event.shiftKey) event.preventDefault() }} onScroll={(event) => keep({ scroll: event.currentTarget.scrollTop })}>
        <PendingInstalls />
        {search.on && (
          <p className="flex items-center gap-(--s4) px-(--s5) text-(length:--t-meta) text-(--text2) max-[760px]:px-(--margin)">
            On {sessions.find((session) => session.machine === search.on)?.machineName ?? search.on}
            <Link to="/sessions" search={(prev: Record<string, unknown>) => ({ ...prev, on: undefined })} className={headWord}>Show all</Link>
          </p>
        )}
        {waiting.length > 0 && !query && (
          <section aria-label="Needs you">
            <h2 className={heading}>Needs you</h2>
            {waiting.map((session) => row(session, titleOf(session), { tabStop: false }))}
          </section>
        )}
        {projects.map((project) => {
          const isFolded = !query && folded.includes(project.key)
          const root = project.families.find(({ root }) => !root.offline)?.root
          const folder = root && projectDirectory(root)
          const inProject = () => root && folder ? [{ label: 'New chat in ' + project.label, run: () => openNew('chat', { machine: root.machine, folder }) }, copyAction('Copy path', folder), { label: 'Project settings…', run: () => void navigate(projectPage(root.machine, folder)) }] : []
          return (
            <section key={project.key} aria-label={project.label} {...contextActions(inProject)}>
              {fold(project.label, !isFolded, () => toggleFold(project.key), isFolded ? project.shown.length : undefined, contextActions(() => [
                ...inProject(), { label: isFolded ? 'Expand' : 'Collapse', run: () => toggleFold(project.key) },
              ]))}
              {!isFolded && project.shown.map(familyRows)}
            </section>
          )
        })}
        {stray.length > 0 && (
          <section aria-label="From agents">
            {fold("From agents", Boolean(query) || strays, () => setStrays(!strays), stray.length)}
            {(query || strays) && stray.map(familyRows)}
          </section>
        )}
        {queries.firstLoadPending && visible.length === 0 && <RowSkeleton lines={2} className="mx-(--margin)" />}
        {Object.entries(queries.errors).map(([id, error]) => (
          <p key={id} role="alert" className="px-(--s5) py-3 text-(length:--t-body) text-(--danger) max-[760px]:px-(--margin)">
            {`Couldn't load sessions from ${machines.find((machine) => machine.id === id)?.name ?? id}: ${error.message}`}
            {traceOf(error) && <> · Trace {traceOf(error)}</>}{" "}
            <button type="button" className={headWord} onClick={() => void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })}>Retry</button>
          </p>
        ))}
        {!queries.firstLoadPending && visible.length === 0 && Object.keys(queries.errors).length === 0 && (
          <p className="px-(--s5) py-3 text-(length:--t-body) max-[760px]:px-(--margin) text-(--text2)">{find ? "No open chat matches." : "No chats yet."}</p>
        )}
        {query && <OlderChats find={query} shown={new Set(sessions.map((row) => row.id))} />}
      </nav>

      <RowSheet sheet={sheet} onClose={() => setSheet(null)} />
      {confirm && (
        <SessionActionAlert
          {...confirm}
          onClose={() => setConfirm(null)}
          onConfirm={() => {
            const { kind, rows: targets } = confirm
            setConfirm(null)
            if (kind === "close") closeRows(targets)
            else for (const row of targets) {
              if (kind === "restart") void commands.restart(row)
              else {
                setStopping((current) => new Set([...current, rowKey(row)]))
                void commands.stop(row).finally(() => setStopping((current) => new Set([...current].filter((key) => key !== rowKey(row)))))
              }
            }
          }}
        />
      )}
    </div>
  )
}
