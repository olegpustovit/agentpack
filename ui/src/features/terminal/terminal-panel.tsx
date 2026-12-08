import "@xterm/xterm/css/xterm.css"
import { useEffect, useId, useRef, useState, useSyncExternalStore, type KeyboardEvent } from "react"
import { useQueryClient, type UseQueryResult } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Banner, Pending } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, Sheet, SheetContent, SheetTitle } from "@/components/kit/overlays"
import { DropdownMenuGroup, DropdownMenuLabel, DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { Button } from "@/components/ui/button"
import { api, errorText, LOCAL, routeMissing, traceOf } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { basename } from "@/lib/format"
import { hud } from "@/lib/hud"
import { newIntentID, useIntent } from "@/lib/intent"
import { cn } from "@/lib/utils"
import { chatShellsQuery } from "./chat-shells"
import { terminalPool } from "./pool"
import { TerminalSession } from "./terminal-session"
import { TerminalScreen } from "./terminal-screen"

const defaultHeight = 260
const heightKey = "agentpack.terminal-panel-height"
const control = "min-h-(--ctl) shrink-0 font-bold text-(--text) hover:bg-(--press)"
type Place = "chat" | "main" | "home"
type DraftShell = { shell: SessionInfo; terminal: TerminalSession; failure?: { error: Error; retry: () => void } }

function shellName(shell: SessionInfo) {
  return shell.title === "Home" ? "~" : basename(shell.directory)
}

function readHeight() {
  try {
    const saved = Number(localStorage.getItem(heightKey))
    if (Number.isFinite(saved) && saved >= 120) return saved
  } catch {
    // Storage is optional.
  }
  return defaultHeight
}

export default function TerminalPanel({ chat, machine, machineName, phone, offline, open, onHide, newShellRequest, shells }: {
  chat: SessionInfo
  machine: string
  machineName: string
  phone: boolean
  offline: boolean
  open: boolean
  onHide: () => void
  newShellRequest: number
  shells: UseQueryResult<SessionInfo[]>
}) {
  const client = useQueryClient()
  const navigate = useNavigate()
  const { queryKey } = chatShellsQuery(machine, chat.id)
  const [selected, setSelected] = useState<string>()
  const tabsId = useId()
  const [confirm, setConfirm] = useState<SessionInfo>()
  const [height, setHeight] = useState(readHeight)
  const [maximized, setMaximized] = useState(false)
  const drag = useRef<{ y: number; height: number; max: number } | null>(null)
  const handled = useRef({ open: false, request: 0 })
  const [waitingTerminal] = useState(() => new TerminalSession(machine))
  const [drafts, setDrafts] = useState<DraftShell[]>([])
  const rows = [...(shells.data ?? []), ...drafts.map(({ shell }) => shell)]
  const active = rows.find((shell) => shell.id === selected) ?? rows.at(-1)
  const [view, setView] = useState<{ id: string; terminal: TerminalSession }>()
  const activeDraft = drafts.find(({ shell }) => shell.id === active?.id)
  const terminal = activeDraft?.terminal ?? (view && view.id === active?.id ? view.terminal : undefined)
  const worktree = Boolean(chat.worktree_of)
  const tabId = (id: string) => `${tabsId}-tab-${id}`
  const panelId = (id: string) => `${tabsId}-panel-${id}`

  function moveTab(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    let next: number
    switch (event.key) {
      case "ArrowLeft": next = (index + rows.length - 1) % rows.length; break
      case "ArrowRight": next = (index + 1) % rows.length; break
      case "Home": next = 0; break
      case "End": next = rows.length - 1; break
      default: return
    }
    const target = rows[next]
    if (!target) return
    event.preventDefault()
    setSelected(target.id)
    document.getElementById(tabId(target.id))?.focus()
  }

  const opening = useRef(new Map<string, { terminal: TerminalSession; request?: Promise<SessionInfo>; closed?: boolean }>())
  const start = useIntent({
    apply: ({ place, id }: { place: Place; id: string }) => {
      const draft = opening.current.get(id) ?? { terminal: new TerminalSession(machine) }
      opening.current.set(id, draft)
      draft.terminal.takeInput(waitingTerminal)
      const shell: SessionInfo = {
        id, directory: place === "main" ? chat.worktree_of || chat.directory : place === "home" ? "~" : chat.directory,
        title: place === "home" ? "Home" : undefined,
        worktree_of: place === "chat" ? chat.worktree_of : undefined,
        harness: "shell", mode: "", transport: "shell",
        state: { interactive: true, running: false, restarting: false, rows: 0, columns: 0, exit_code: 0 },
      }
      setDrafts((current) => [...current.filter((item) => item.shell.id !== id), { shell, terminal: draft.terminal }])
      setSelected(id)
    },
    request: ({ place, id }) => {
      const request = api<SessionInfo>("/api/sessions", { machine, body: { transport: "shell", parent_id: chat.id, place }, signal: AbortSignal.timeout(90_000) })
      const draft = opening.current.get(id)
      if (draft) draft.request = request
      return request
    },
    accepted: (shell, _, id) => {
      const draft = opening.current.get(id)
      if (draft?.closed) return
      opening.current.delete(id)
      if (draft) {
        terminalPool.get(machine, shell.id, () => draft.terminal)
        draft.terminal.setSessionId(shell.id)
      }
      client.setQueryData<SessionInfo[]>(queryKey, (current) => [...(current ?? []).filter((row) => row.id !== shell.id), shell])
      setSelected((current) => current === id ? shell.id : current)
      setDrafts((current) => current.filter((item) => item.shell.id !== id))
    },
    failed: (error, { id }, retry) => {
      const draft = opening.current.get(id)
      if (draft?.closed) return
      setDrafts((current) => current.map((draft) => draft.shell.id === id ? { ...draft, failure: { error, retry } } : draft))
      hud.error(`Couldn't open terminal: ${errorText(error)}`, retry, error)
    },
  })
  const finish = useIntent({
    apply: ({ shell, promote }: { shell: SessionInfo; promote: boolean }) => {
      const draft = drafts.find((item) => item.shell.id === shell.id)
      const openingDraft = opening.current.get(shell.id)
      if (openingDraft) openingDraft.closed = true
      if (draft) setDrafts((current) => current.filter((item) => item.shell.id !== shell.id))
      else client.setQueryData<SessionInfo[]>(queryKey, (current) => current?.filter((row) => row.id !== shell.id) ?? [])
      if (shell.id === active?.id) {
        const index = rows.findIndex((row) => row.id === shell.id)
        const neighbor = rows[index + 1] ?? rows[index - 1]
        if (neighbor) {
          setSelected(neighbor.id)
          document.getElementById(tabId(neighbor.id))?.focus()
        }
      }
      if (promote) {
        client.setQueryData<SessionInfo[]>(["m", LOCAL, "sessions"], (current) => [{ ...shell, parent_id: undefined, node_id: shell.node_id ?? machine }, ...(current ?? []).filter((row) => row.id !== shell.id)])
        void navigate({ to: "/sessions/$machine/$sessionId", params: { machine, sessionId: shell.id } })
      }
      return () => {
        if (openingDraft) {
          openingDraft.closed = false
          void openingDraft.request?.then((row) => {
            opening.current.delete(shell.id)
            terminalPool.get(machine, row.id, () => openingDraft.terminal)
            openingDraft.terminal.setSessionId(row.id)
            client.setQueryData<SessionInfo[]>(queryKey, (current) => current?.some((item) => item.id === row.id) ? current : [...(current ?? []), row])
            setSelected(row.id)
          }, () => { if (draft) setDrafts((current) => [...current, draft]) })
        } else client.setQueryData<SessionInfo[]>(queryKey, (current) => current?.some((row) => row.id === shell.id) ? current : [...(current ?? []), shell])
        if (promote) {
          client.setQueryData<SessionInfo[]>(["m", LOCAL, "sessions"], (current) => current?.filter((row) => row.id !== shell.id))
          if (location.pathname.endsWith(`/${encodeURIComponent(shell.id)}`)) void navigate({ to: "/sessions/$machine/$sessionId", params: { machine, sessionId: chat.id }, replace: true })
        }
      }
    },
    request: async ({ shell, promote }, id) => {
      const draft = opening.current.get(shell.id)
      const remote = draft ? await draft.request?.catch(() => undefined) : shell
      if (!remote) return
      await api(`/api/sessions/${encodeURIComponent(remote.id)}/${promote ? "detach-shell" : "stop"}`, { machine, method: "POST", idempotencyKey: id })
      return remote
    },
    accepted: (shell, { shell: original, promote }) => {
      if (promote) void client.invalidateQueries({ queryKey: ["m", LOCAL, "sessions"], exact: true })
      else {
        if (shell) {
          client.setQueryData<SessionInfo[]>(queryKey, (current) => current?.filter((row) => row.id !== shell.id) ?? [])
          terminalPool.dispose(machine, shell.id)
        }
        opening.current.get(original.id)?.terminal.dispose()
        opening.current.delete(original.id)
        if (!client.getQueryData<SessionInfo[]>(queryKey)?.length && !opening.current.size && open) onHide()
      }
    },
    failed: (error, { promote }, retry) => hud.error(`Couldn't ${promote ? "open the terminal as a session" : "close the terminal"}: ${errorText(error)}`, retry, error),
  })

  function startShell(place: Place) {
    const id = newIntentID()
    start.mutate({ place, id }, id)
  }
  const ready = shells.isSuccess
  const hasShells = rows.length > 0
  useEffect(() => {
    if (!open) {
      handled.current.open = false
      setMaximized(false)
      return
    }
    if (offline) return
    const requested = newShellRequest !== handled.current.request
    if (!requested && !ready) return
    const firstOpen = !handled.current.open
    handled.current = { open: true, request: newShellRequest }
    if (requested || (firstOpen && !hasShells)) startShell("chat")
  }, [open, offline, ready, hasShells, newShellRequest, startShell])

  const activeId = activeDraft ? undefined : active?.id
  useEffect(() => {
    if (activeId && open) {
      const terminal = terminalPool.get(machine, activeId, () => new TerminalSession(machine, activeId))
      terminal.takeInput(waitingTerminal)
      setView({ id: activeId, terminal })
    }
  }, [machine, activeId, open, waitingTerminal])

  function close(shell: SessionInfo) {
    // Prefer the worker's report. Older peers may have no command state for a detached terminal.
    if (drafts.some((item) => item.shell.id === shell.id)) {
      finish.mutate({ shell, promote: false })
      return
    }
    const snapshot = terminalPool.peek(machine, shell.id)?.getSnapshot()
    const command = snapshot?.shellCommand ?? shell.state.shell_command
    if (command !== "idle" || snapshot?.busy) setConfirm(shell)
    else finish.mutate({ shell, promote: false })
  }

  function resize(value: number) {
    setHeight(value)
    try {
      localStorage.setItem(heightKey, String(value))
    } catch {
      // Storage is optional.
    }
  }

  const error = shells.error
  const body = (
    <>
      <header className="flex min-h-(--ctl) shrink-0 items-center gap-(--s5) bg-(--surface) px-(--s5) text-(length:--t-meta)">
        <div role="tablist" aria-label="Terminals" className="flex min-w-0 items-center gap-px overflow-x-auto rounded-(--r-ctl)">
          {rows.map((shell, index) => (
            <ShellTab key={shell.id} shell={shell} machineName={machineName} id={tabId(shell.id)} panel={panelId(shell.id)}
              active={shell.id === active?.id} offline={offline} pending={drafts.some((item) => item.shell.id === shell.id && !item.failure)}
              failed={drafts.some((item) => item.shell.id === shell.id && item.failure)}
              select={() => setSelected(shell.id)} close={() => close(shell)} move={(event) => moveTab(event, index)} />
          ))}
        </div>
        <Menu>
          <MenuTrigger disabled={offline} aria-label="New terminal" title="New terminal (Ctrl+Shift+`)"
            className="flex h-(--ctl-h-sm) shrink-0 items-center gap-px rounded-(--r-ctl) ps-(--s2) pe-(--s1) text-(--fg2) hover:bg-(--hover) disabled:opacity-35">
            New
          </MenuTrigger>
          <MenuContent side="top" className="min-w-72">
            <DropdownMenuGroup>
              <DropdownMenuLabel className="ps-(--s4) text-(length:--fs-xs) text-(--fg3)">New terminal on {machineName}</DropdownMenuLabel>
              <MenuItem shortcut="⌃⇧`" onClick={() => startShell("chat")}>
                {basename(chat.directory)} <span className="text-(--fg2)">{worktree ? "this chat’s worktree" : "this chat’s folder"}</span>
              </MenuItem>
              <MenuItem onClick={() => startShell("main")}>
                {basename(chat.worktree_of || chat.directory)} <span className="text-(--fg2)">main folder</span>
              </MenuItem>
              <MenuItem onClick={() => startShell("home")}>~ <span className="text-(--fg2)">home folder</span></MenuItem>
            </DropdownMenuGroup>
            <DropdownMenuSeparator />
            <MenuItem disabled={!active || Boolean(activeDraft) || offline} onClick={() => active && finish.mutate({ shell: active, promote: true })}>Open as session</MenuItem>
          </MenuContent>
        </Menu>
        <span className="flex-1" />
        {!phone && <button type="button" className={control} aria-label={maximized ? "Restore terminal" : "Maximize terminal"} title={maximized ? "Restore terminal" : "Maximize terminal"}
          onClick={() => { setMaximized(!maximized); terminal?.focus() }}>{maximized ? "Restore" : "Maximize"}</button>}
        <button type="button" className={control} aria-label="Hide terminal" title="Hide terminal (⌘J)" onClick={onHide}>Hide</button>
      </header>
      {offline ? <Banner>{machineName} is offline. Its shells come back when it reconnects.</Banner>
        : error && <Banner tone={routeMissing(error) ? "warn" : "danger"} action={<Button size="sm" onClick={() => void shells.refetch()}>Retry</Button>}>
          {routeMissing(error) ? "Update this machine to use chat terminals." : `Couldn't load terminals: ${error.message}${traceOf(error) ? ` · Trace ${traceOf(error)}` : ""}`}
        </Banner>}
      {!offline && !active && (shells.isPending || start.isPending || Boolean(error)) && (
        <PanelScreen terminal={waitingTerminal} visible={open} phone={phone} failed={Boolean(error)}
          location={`${machineName} · ${chat.directory}`} />
      )}
    </>
  )

  const screens = rows.map((shell) => {
    const selected = shell.id === active?.id
    return (
      <div key={shell.id} id={panelId(shell.id)} role="tabpanel" aria-labelledby={tabId(shell.id)} hidden={!selected}
        className="flex min-h-0 flex-1 flex-col [&[hidden]]:hidden">
        {selected && activeDraft?.failure && <Banner tone="danger" action={<Button size="sm" onClick={activeDraft.failure.retry}>Retry</Button>}>
          {`Couldn't open terminal: ${errorText(activeDraft.failure.error)}${traceOf(activeDraft.failure.error) ? ` · Trace ${traceOf(activeDraft.failure.error)}` : ""}`}
        </Banner>}
        {selected && terminal && (
          <PanelScreen terminal={terminal} visible={open} phone={phone} failed={Boolean(activeDraft?.failure)} location={`${machineName} · ${shell.directory}`} onExit={() => {
            client.setQueryData<SessionInfo[]>(queryKey, (current) => current?.filter((row) => row.id !== shell.id) ?? [])
            terminalPool.dispose(machine, shell.id)
            if (rows.length === 1 && open) onHide()
          }} />
        )}
      </div>
    )
  })

  return (
    <>
      {phone ? (
        <Sheet open={open} onOpenChange={(next) => !next && open && onHide()}>
          <SheetContent finalFocus={false} className="flex h-[60dvh] max-h-[85dvh] flex-col gap-0 overflow-hidden bg-(--terminal-bg) p-0">
            <SheetTitle className="sr-only">Terminal</SheetTitle>
            {body}
            {screens}
          </SheetContent>
        </Sheet>
      ) : (
        <section aria-label="Terminal" hidden={!open} className={cn("flex min-h-0 shrink-0 flex-col border-t-2 border-(--edge) bg-(--terminal-bg) [&[hidden]]:hidden",
          maximized && open ? "absolute inset-0 z-30" : "relative max-h-[calc(100%-120px)]")}
          style={maximized && open ? undefined : { height }}>
          {!maximized && <div role="separator" tabIndex={0} aria-orientation="horizontal" aria-label="Resize terminal" aria-valuemin={120} aria-valuenow={height}
            className="absolute -top-[3px] inset-x-0 z-10 h-[6px] cursor-row-resize hover:border-t-2 hover:border-(--accent)"
            onPointerDown={(event) => {
              const panel = event.currentTarget.parentElement
              if (!panel) return
              event.currentTarget.setPointerCapture(event.pointerId)
              drag.current = { y: event.clientY, height: panel.offsetHeight, max: Math.max(120, (panel.parentElement?.clientHeight ?? height) - 160) }
            }}
            onPointerMove={(event) => {
              const from = drag.current
              if (from) resize(Math.max(120, Math.min(from.max, from.height + from.y - event.clientY)))
            }}
            onLostPointerCapture={() => { drag.current = null }}
            onDoubleClick={() => resize(defaultHeight)}
            onKeyDown={(event) => {
              const max = Math.max(120, (event.currentTarget.parentElement?.parentElement?.clientHeight ?? height) - 160)
              if (event.key === "ArrowUp" || event.key === "ArrowDown" || event.key === "Home") {
                event.preventDefault()
                resize(event.key === "Home" ? defaultHeight : Math.max(120, Math.min(max, height + (event.key === "ArrowUp" ? 16 : -16))))
              }
            }} />}
          {body}
          {screens}
        </section>
      )}
      <ConfirmAlert open={!!confirm} onOpenChange={(next) => !next && setConfirm(undefined)}>
        <ConfirmAlertContent title={`Close ${confirm ? shellName(confirm) : ""} terminal?`}
          description="Closing the shell ends any command running in it."
          destructiveLabel="Close terminal" onConfirm={() => {
            if (confirm) finish.mutate({ shell: confirm, promote: false })
            setConfirm(undefined)
          }} />
      </ConfirmAlert>
    </>
  )
}

function ShellTab({ shell, machineName, id, panel, active, offline, pending, failed, select, close, move }: {
  shell: SessionInfo; machineName: string; id: string; panel: string; active: boolean; offline: boolean; pending: boolean; failed: boolean; select: () => void; close: () => void; move: (event: KeyboardEvent<HTMLButtonElement>) => void
}) {
  const name = shellName(shell)
  return (
    <div role="presentation" className={cn("group flex h-(--ctl-h-sm) max-w-55 shrink-0 items-center rounded-(--r-row) pe-(--s2) text-(length:--fs-sm) text-(--fg2) hover:bg-(--hover)",
      active && "font-bold text-(--text)")}>
      <button type="button" role="tab" id={id} aria-selected={active} aria-controls={panel} tabIndex={active ? 0 : -1}
        aria-description={`${machineName} · ${shell.directory}`}
        title={`${machineName} · ${shell.directory}`} onClick={select} onKeyDown={move}
        className="flex min-w-0 items-center gap-(--s2) whitespace-nowrap ps-(--s3)">
        <Pending pending={pending} className="truncate">{name}</Pending>
        {failed ? <span className="text-(--danger)">Failed</span> : pending ? null
          : shell.worktree_of && <span className="text-(--fg3)">· worktree</span>}
      </button>
      <button type="button" aria-label={`Close ${name} terminal`} title={`Close ${machineName} · ${shell.directory}`} tabIndex={active ? 0 : -1} disabled={offline} onClick={close}
        className={cn("grid min-h-(--ctl-h-sm) min-w-(--ctl-h-sm) shrink-0 place-items-center rounded-(--r-row) text-(--fg3) hover:bg-(--press) hover:text-(--fg) disabled:opacity-35",
          !active && "opacity-0 focus-visible:opacity-100 group-hover:opacity-100 pointer-coarse:opacity-100")}>×</button>
    </div>
  )
}

function PanelScreen({ terminal, visible, phone, failed, location, onExit }: { terminal: TerminalSession; visible: boolean; phone: boolean; failed: boolean; location: string; onExit?: () => void }) {
  const stage = useRef<HTMLDivElement>(null)
  const snapshot = useSyncExternalStore(terminal.subscribe, terminal.getSnapshot)
  useEffect(() => {
    const element = stage.current
    if (!visible || !element) return
    terminal.attach(element, { panel: true, focus: !phone && !document.activeElement?.matches("[role=tab]") })
    return () => terminal.detach(element)
  }, [terminal, visible, phone])
  useEffect(() => {
    if (snapshot.ended) onExit?.()
  }, [snapshot.ended, onExit])
  return (
    <>
      <div className="flex shrink-0 items-center gap-(--s3) bg-(--chrome) px-(--s4) py-(--s1) text-(length:--fs-xs) text-(--fg2)">
        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{location}</span>
        {phone && <button type="button" className="h-(--ctl-h-sm) rounded-(--r-ctl) px-(--s2) hover:bg-(--hover) disabled:opacity-50" disabled={!snapshot.canType} onClick={() => terminal.focus()}>Keyboard</button>}
      </div>
      {snapshot.banner && <Banner>{snapshot.banner}</Banner>}
      <TerminalScreen stageRef={stage} snapshot={failed ? { ...snapshot, loading: false } : snapshot} terminal={terminal} />
    </>
  )
}
