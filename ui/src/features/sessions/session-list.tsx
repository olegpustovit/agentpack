import { CrewRow } from "@/features/crew/avatar"
import { useEffect, useRef, useState, type KeyboardEvent } from "react"
import { Link, useNavigate, useParams, useRouter, useSearch } from "@tanstack/react-router"
import { rememberSession } from "@/features/shell/views"
import { terminalPool } from "@/features/terminal/pool"
import { use as trackUse } from "@/lib/telemetry"
import { projectPage, useSessionCommands } from "./actions"
import { projectDirectory } from "./git"
import { lastActivity, rowKey, treeSessions, type ListedSession } from "./group"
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
const word = "inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-semibold text-(--text) hover:underline underline-offset-4"

// Needs you, then working, then by last activity: the app sorts, so nobody has to.
function rank(session: ListedSession): number {
  const state = sessionGlyphState(session)
  return state === "needsYou" ? 0 : state === "running" ? 1 : 2
}

export function SessionList() {
  const { queries, sessions } = useListedSessions()
  const params = useParams({ strict: false })
  const navigate = useNavigate()
  const router = useRouter()
  const search = useSearch({ strict: false }) as { q?: string }
  const [find, setFind] = useState<string | null>(search.q ?? null)
  const findRef = useRef<HTMLInputElement>(null)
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
  const routeKey = params.machine && params.sessionId ? `${params.machine}:${params.sessionId}` : undefined

  // Finding reaches closed chats too (and OlderChats the cold ones), so History needs no screen of its own.
  const rows = treeSessions(sessions)
    .filter((session) => !closing.has(rowKey(session)) && (find ? matchesFind(session, find) : !session.closed_at))
    .toSorted((a, b) => rank(a) - rank(b) || (lastActivity(b) ?? "").localeCompare(lastActivity(a) ?? ""))
  const manyMachines = new Set(sessions.map((session) => session.machine)).size > 1
  const tabStop = rows.some((row) => rowKey(row) === routeKey) ? routeKey : rows[0] && rowKey(rows[0])

  useEffect(() => {
    function onFind(event: globalThis.KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
        event.preventDefault()
        trackUse("key.find")
        setFind((current) => current ?? "")
        requestAnimationFrame(() => findRef.current?.focus())
      }
    }
    window.addEventListener("keydown", onFind)
    return () => window.removeEventListener("keydown", onFind)
  }, [])

  function openRow(row: ListedSession, replace = false) {
    void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: row.machine, sessionId: row.id }, search: true, replace })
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

  // Closing stops a busy agent first, so that case is reviewed; idle chats close at once and can be undone.
  function requestClose(row: ListedSession) {
    if (sessionRules(row).busy) setConfirm({ kind: "close", rows: [row] })
    else closeRow(row)
  }

  function closeRow(row: ListedSession) {
    if (routeKey === rowKey(row)) {
      const next = rows.find((other) => rowKey(other) !== routeKey)
      if (next) openRow(next, true)
      else void navigate({ to: "/sessions", search: true, replace: true })
    }
    void commands.close([row])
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
      <CrewRow />
      <header className="flex shrink-0 flex-wrap items-baseline gap-x-(--s6) px-(--s5) pb-(--s3) max-[760px]:px-(--margin)">
        <h1 className="me-auto text-(length:--t-hero) leading-[1.15] font-bold tracking-[-.03em]">Chats</h1>
        <Link to="." search={(prev: Record<string, unknown>) => ({ ...prev, new: "1", machine: undefined, folder: undefined })} replace data-ui="sidebar.new-session" className={word}>New</Link>
          {find === null ? (
            <button type="button" data-ui="sidebar.view-options" className={word} onClick={() => { setFind(""); requestAnimationFrame(() => findRef.current?.focus()) }}>Find</button>
          ) : (
            <input ref={findRef} aria-label="Find a chat" placeholder="Name, project, machine" value={find}
              onChange={(event) => setFind(event.currentTarget.value)}
              onKeyDown={(event) => { if (event.key === "Escape") setFind(null) }}
              onBlur={() => { if (!find) setFind(null) }}
              className="order-last min-h-(--ctl) w-full min-w-0 border-0 border-b-2 border-(--edge) bg-transparent text-(length:--t-body) outline-none placeholder:text-(--text2)" />
          )}
      </header>

      <nav aria-label="Chats" className="min-h-0 flex-1 overflow-y-auto pb-(--s4)" onKeyDown={onKeyDown}>
        <PendingInstalls />
        {rows.map((session) => {
          const key = rowKey(session)
          return (
            <SessionRow
              key={key}
              session={session}
              selected={key === routeKey}
              tabStop={key === tabStop}
              stopping={stopping.has(key)}
              machine={manyMachines ? session.machineName : undefined}
              actions={actionsFor(session, key === routeKey)}
              renaming={renamingKey === key}
              onRenameEnd={() => setRenamingKey(null)}
            />
          )
        })}
        {!queries.firstLoadPending && rows.length === 0 && (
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
