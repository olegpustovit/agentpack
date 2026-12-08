import { Fragment, useState, type KeyboardEvent } from "react"
import { Link, useNavigate, useParams, useRouter, useSearch } from "@tanstack/react-router"
import { ColumnHead, headWord } from "@/features/shell/column-head"
import { rememberSession } from "@/features/shell/views"
import { terminalPool } from "@/features/terminal/pool"
import { LOCAL } from "@/lib/api"
import { cn } from "@/lib/utils"
import { label } from "./galley"
import { projectPage, useSessionCommands } from "./actions"
import { projectDirectory } from "./git"
import { helperCount, lastActivity, rowKey, treeSessions, type ListedSession } from "./group"
import { matchesFind, OlderChats } from "./history"
import { PendingInstalls } from "./pending-installs"
import { useListedSessions } from "./queries"
import { sessionRules } from "./rules"
import { SessionActionAlert } from "./session-action-alert"
import { SessionRow, type RowActions } from "./session-row"
import { RowSheet, type SheetState } from "./session-sheets"
import { sessionGlyphState } from "./session-status"

type Confirm = { kind: "stop" | "restart" | "close"; rows: ListedSession[] }

const isMac = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform)

// Needs you, then working, then by last activity: the app sorts, so nobody has to.
const groups = ["Needs you", "Working", "Earlier"]
function rank(session: ListedSession): number {
  const state = sessionGlyphState(session)
  return state === "needsYou" ? 0 : state === "running" || state === "starting" || state === "waiting" ? 1 : 2
}

export function SessionList() {
  const { machines, queries, sessions } = useListedSessions()
  const params = useParams({ strict: false })
  const navigate = useNavigate()
  const router = useRouter()
  const search = useSearch({ strict: false }) as { q?: string; on?: string; new?: string }
  const [find, setFind] = useState<string | null>(search.q ?? null)
  const [sheet, setSheet] = useState<SheetState | null>(null)
  const [renamingKey, setRenamingKey] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<Confirm | null>(null)
  const [stopping, setStopping] = useState<ReadonlySet<string>>(new Set())
  const [closing, setClosing] = useState<ReadonlySet<string>>(new Set())
  const commands = useSessionCommands((session, pending) => {
    const key = rowKey(session)
    setClosing((current) => {
      const next = new Set(current)
      if (pending) next.add(key)
      else next.delete(key)
      return next
    })
  })
  // New chat covers the route's chat, so no row is selected then.
  const routeKey = search.new !== "1" && params.machine && params.sessionId ? `${params.machine}:${params.sessionId}` : undefined

  // Finding reaches closed chats too (and OlderChats the cold ones), so History needs no screen of its own.
  const tree = treeSessions(sessions)
  // Helpers are a build's second level: counted on its row and opened inside it, never rows of their own.
  const rows = tree
    .filter((session) => !session.parent_id || !tree.some((row) => row.id === session.parent_id))
    .filter((session) => !closing.has(rowKey(session)) && (!search.on || session.machine === search.on) && (find ? matchesFind(session, find) : !session.closed_at))
    .toSorted((a, b) => rank(a) - rank(b) || (lastActivity(b) ?? "").localeCompare(lastActivity(a) ?? ""))
  const tabStop = rows.some((row) => rowKey(row) === routeKey) ? routeKey : rows[0] && rowKey(rows[0])

  function openRow(row: ListedSession, replace = false) {
    void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: row.machine, sessionId: row.id }, search: true, replace })
  }

  function closeRow(row: ListedSession) {
    if (routeKey === rowKey(row)) {
      const next = rows.find((other) => rowKey(other) !== routeKey)
      if (next) openRow(next, true)
      else void navigate({ to: "/sessions", search: true, replace: true })
    }
    void commands.close([row])
  }

  // Closing stops a busy agent first, so that case is reviewed; idle chats close at once and can be undone.
  function requestClose(row: ListedSession) {
    if (sessionRules(row).busy) setConfirm({ kind: "close", rows: [row] })
    else closeRow(row)
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    const elements = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("[data-row-key]"))
    const current = elements.indexOf(event.target as HTMLElement)
    const row = rows[current]
    if (!row) return
    if (event.key === "Enter") {
      event.preventDefault()
      ;(event.target as HTMLElement).blur()
      openRow(row)
      terminalPool.focus(row.machine, row.id)
    } else if (event.key === "F2" && sessionRules(row).rename) {
      event.preventDefault()
      setRenamingKey(rowKey(row))
    } else if ((event.key === "Backspace" || event.key === "Delete") && (isMac ? event.metaKey : event.ctrlKey) && sessionRules(row).close) {
      event.preventDefault()
      requestClose(row)
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault()
      const next = Math.min(Math.max(current + (event.key === "ArrowDown" ? 1 : -1), 0), elements.length - 1)
      elements[next]?.focus()
      if (!event.repeat && rows[next]) openRow(rows[next], /^\/sessions\/[^/]+\/[^/]+/.test(router.history.location.pathname))
    }
  }

  function actionsFor(row: ListedSession, selected: boolean): RowActions {
    return {
      rename: () => setRenamingKey(rowKey(row)),
      restart: () => setConfirm({ kind: "restart", rows: [row] }),
      resume: () => {
        void commands.resume(row)
        if (!selected) openRow(row)
      },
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

  return (
    <div className="flex h-full min-h-0 flex-col bg-(--bg)">
      <ColumnHead view="sessions" find={find} onFind={setFind} findLabel="Find a chat" findHint="Name, project, machine"
        create={<Link to="/sessions" search={(prev: Record<string, unknown>) => ({ ...prev, new: "1", machine: undefined, folder: undefined })} data-ui="sidebar.new-session" className={headWord}>New</Link>} />

      <nav aria-label="Chats" className="min-h-0 flex-1 overflow-y-auto" onKeyDown={onKeyDown}>
        <PendingInstalls />
        {search.on && (
          <p className="flex items-center gap-(--s4) px-(--s5) text-(length:--t-meta) text-(--text2) max-[760px]:px-(--margin)">
            On {rows[0]?.machineName ?? search.on}
            <Link to="/sessions" search={(prev: Record<string, unknown>) => ({ ...prev, on: undefined })} className={headWord}>Show all</Link>
          </p>
        )}
        {rows.map((session, index) => {
          const key = rowKey(session)
          const group = groups[rank(session)]!
          return (
            <Fragment key={key}>
            {(index === 0 || rank(rows[index - 1]!) !== rank(session)) && <h2 className={cn(label, "px-(--s5) pt-(--s5) pb-(--s1) max-[760px]:px-(--margin)")}>{group}</h2>}
            <SessionRow
              session={session}
              selected={key === routeKey}
              tabStop={key === tabStop}
              stopping={stopping.has(key)}
              helpers={helperCount(session, tree)}
              machine={session.machine === LOCAL ? undefined : session.machineName}
              actions={actionsFor(session, key === routeKey)}
              renaming={renamingKey === key}
              onRenameEnd={() => setRenamingKey(null)}
            />
            </Fragment>
          )
        })}
        {Object.entries(queries.errors).map(([id, error]) => (
          <p key={id} role="alert" className="px-(--s5) py-3 text-(length:--t-body) text-(--danger) max-[760px]:px-(--margin)">
            {`Couldn't load sessions from ${machines.find((machine) => machine.id === id)?.name ?? id}: ${error.message}`}
          </p>
        ))}
        {!queries.firstLoadPending && rows.length === 0 && Object.keys(queries.errors).length === 0 && (
          <p className="px-(--s5) py-3 text-(length:--t-body) max-[760px]:px-(--margin) text-(--text2)">{find ? "No open chat matches." : "No chats yet."}</p>
        )}
        {find && <OlderChats find={find} shown={new Set(rows.map((row) => row.id))} />}
      </nav>

      <RowSheet sheet={sheet} onClose={() => setSheet(null)} />
      {confirm && (
        <SessionActionAlert
          {...confirm}
          onClose={() => setConfirm(null)}
          onConfirm={() => {
            const { kind, rows: targets } = confirm
            setConfirm(null)
            for (const row of targets) {
              if (kind === "close") closeRow(row)
              else if (kind === "restart") void commands.restart(row)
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
