import { useOwner } from "@/features/threads/queries"
import type { KeyboardEvent, MouseEvent } from "react"
import { Link } from "@tanstack/react-router"
import { copyText } from "@/lib/hud"
import { Menu, MenuContent, MenuItem, MenuTrigger, RowContextMenu, RowContextMenuContent, RowContextMenuItem, RowContextMenuTrigger } from "@/components/kit/overlays"
import { ContextMenuSeparator } from "@/components/ui/context-menu"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { harnessName, plural, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { buildList, lastActivity, rowKey, sessionLabel, shortTitle, type ListedSession } from "./group"
import { useListedSessions } from "./queries"
import { InlineRename } from "./inline-rename"
import { openWaits, sessionGlyphState, sessionStatusWord, useSteadyGlyph, waitingWord } from "./session-status"
import { quiet } from "./galley"
import { sessionRules } from "./rules"

export type RowActions = {
  rename: () => void
  restart: () => void
  resume: () => void
  stop: () => void
  move: () => void
  close: () => void
  installPackage: () => void
  reconnect: () => void
  closeTerminal: () => void
  projectSettings: () => void
  tools: () => void
}

type Entry = { label: string; shortcut?: string; disabled: boolean; checked?: boolean; ui?: string; run: () => void } | "separator"

const closeShortcut = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform) ? "⌘⌫" : "Ctrl+Del"

function menuEntries(session: ListedSession, selected: boolean, actions: RowActions): Entry[] {
  const rules = sessionRules(session)
  return [
    { label: "Rename…", shortcut: "F2", disabled: !rules.rename, run: actions.rename },
    rules.resume
      ? { label: "Resume", disabled: false, run: actions.resume }
      : { label: "Restart…", disabled: !rules.restart, run: actions.restart },
    { label: "Stop agent…", disabled: !rules.stop, run: actions.stop },
    { label: "Move to…", disabled: !rules.move, run: actions.move, ui: "row.move" },
    // A chat has no terminal to reconnect or close.
    ...(session.transport === "acp" ? [
      { label: "agentpack Tools", checked: Boolean(session.tools), disabled: session.offline || Boolean(session.archived_at), run: actions.tools },
    ] : [
      { label: "Reconnect", disabled: !rules.reconnect, run: actions.reconnect },
      { label: "Close terminal", disabled: !selected, run: actions.closeTerminal },
    ]),
    // For bug reports: the ID finds the session's state and diagnostic traces.
    { label: "Copy session ID", disabled: false, run: () => copySessionId(session.id) },
    "separator",
    // The project this session runs in.
    { label: "Install package…", disabled: !rules.projectSettings, run: actions.installPackage },
    { label: "Project settings…", disabled: !rules.projectSettings, run: actions.projectSettings },
    "separator",
    // Last, like every removing command; undoable, so it never asks unless an agent is working.
    { label: "Close", shortcut: closeShortcut, disabled: !rules.close, run: actions.close },
  ]
}

function copySessionId(text: string) {
  void copyText(text, `Couldn't copy. ${text.replaceAll("\n", ", ")}`)
}

// Both menus share one entry list and show only what applies.
export function shownEntries<T extends { disabled?: boolean } | "separator">(entries: T[]): T[] {
  const kept = entries.filter((entry) => entry === "separator" || !entry.disabled)
  return kept.filter((entry, index) => entry !== "separator" || (index > 0 && index < kept.length - 1 && kept[index - 1] !== "separator"))
}

function renderEntries(entries: Entry[], context: boolean) {
  const Item = context ? RowContextMenuItem : MenuItem
  return shownEntries(entries).map((entry, index) => {
    if (entry === "separator") return context ? <ContextMenuSeparator key={index} /> : <DropdownMenuSeparator key={index} />
    const check = entry.checked === undefined ? {} : { role: "menuitemcheckbox", "aria-checked": entry.checked }
    const ui = entry.ui ? { "data-ui": entry.ui } : {}
    return (
      <Item key={entry.label} shortcut={entry.shortcut} onClick={entry.run} {...check} {...ui}>
        {entry.checked ? `${entry.label}: on` : entry.label}
      </Item>
    )
  })
}

// WebKit sends no contextmenu event for Shift+F10 or the context-menu key, so the key opens the menu itself.
function openFromKeyboard(event: KeyboardEvent<HTMLElement>) {
  if (!(event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey))) return
  event.preventDefault()
  const box = event.currentTarget.getBoundingClientRect()
  event.currentTarget.dispatchEvent(new globalThis.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: box.left + box.width / 2, clientY: box.top + box.height / 2 }))
}

// A title and one line of words: state first. A root's agent chats open behind its count word; a family
// chat is one line. The lime bar is the only decoration.
export function SessionRow({ session, title, selected, picked = false, tabStop, stopping, machine, actions, renaming = false, onRenameEnd, needsBelow = false, family, via, started }: {
  session: ListedSession
  /** The shortened display title; the full one is the tooltip. */
  title: string
  selected: boolean
  /** One of several rows picked with Shift for one Close. */
  picked?: boolean
  tabStop: boolean
  stopping: boolean
  /** Named only when it is not this machine. */
  machine?: string
  actions: RowActions
  renaming?: boolean
  onRenameEnd?: () => void
  /** A chat in this root's family waits on the person. */
  needsBelow?: boolean
  /** The root's count word; absent on family rows and roots with no agent chats. */
  family?: { count: number; open: boolean; toggle: () => void }
  /** A family row started by another family chat, named here. */
  via?: string
  /** A repeated title's start time, said instead of its age. */
  started?: string
}) {
  const state = useSteadyGlyph(sessionGlyphState(session), session.transport === "acp")
  const minute = useNow(true, 60_000)
  const needs = state === "needsYou"
  const working = state === "running" && !stopping
  const child = via !== undefined
  const at = lastActivity(session)
  const status = sessionStatusWord(session, stopping)
  const word = needs ? "needs you"
    : stopping ? "stopping"
    : state === "running" ? "working"
    : state === "starting" ? "starting"
    : state === "waiting" ? waitingWord(openWaits(session, minute), minute)?.toLowerCase()
    // An ended chat says when, not "Stopped": the next message resumes it. A stopped terminal says so.
    : status && !(session.transport === "acp" && status.startsWith("Stopped")) ? status.toLowerCase() : at && shortAge(new Date(at), minute)
  // A build is anonymous work; the personal agent that started it is named, never drawn.
  const by = useOwner(session.id)?.name
  const meta = child ? [via && `via ${via}`, needs || state === "running" ? word : started ?? word].filter(Boolean).join(" · ")
    : [working ? undefined : word, harnessName(session.harness), machine, by && `for ${by}`].filter(Boolean).join(" · ")
  const entries = menuEntries(session, selected, actions)

  function onDoubleClick(event: MouseEvent<HTMLElement>) {
    if (!sessionRules(session).rename) return
    event.preventDefault()
    actions.rename()
  }

  return (
    <RowContextMenu>
      <RowContextMenuTrigger render={<div className="group/row relative flex" onKeyDown={openFromKeyboard} onDoubleClick={onDoubleClick} />}>
        {(needs || needsBelow || selected) && <span aria-hidden data-motion={needs || needsBelow ? "needs" : undefined} className={cn("absolute inset-y-0.5 left-0 z-10", needs || needsBelow ? "w-1.5 bg-(--signal)" : "w-[3px] bg-(--text)")} />}
        <div className="relative min-w-0 flex-1">
          {renaming ? (
            <div className={cn("flex items-center px-(--s5) max-[760px]:px-(--margin)", child ? "min-h-(--row-h) ps-(--s8)" : "min-h-(--row-list)")}>
              <InlineRename row={session} onDone={() => onRenameEnd?.()} onCancel={() => onRenameEnd?.()} />
            </div>
          ) : (
            <Link
              to="/sessions/$machine/$sessionId"
              params={{ machine: session.machine, sessionId: session.id }}
              search={(prev: Record<string, unknown>) => ({ ...prev, sub: undefined, new: undefined, with: undefined, machine: undefined, folder: undefined })}
              aria-current={selected ? "true" : undefined}
              data-picked={picked || undefined}
              tabIndex={tabStop ? 0 : -1}
              title={sessionLabel(session)}
              data-row-key={rowKey(session)}
              // The terminal leaves focus on a keyboard-focused row (terminal-session.ts).
              data-source-row
              data-ui="row.open"
              className={cn("flex items-center gap-(--s4) px-(--s5) hover:bg-(--press) focus-visible:bg-(--press) max-[760px]:px-(--margin)",
                child ? "h-(--row-h) ps-(--s8) max-[760px]:ps-[calc(var(--margin)+var(--s5))]" : "min-h-(--row-list) max-[760px]:py-2", picked && "bg-(--press)")}
            >
              {child ? (
                <>
                  <span className={cn("min-w-0 flex-1 truncate text-(length:--t-body)", needs ? "font-bold" : selected && "font-[650]")}>{title}</span>
                  <span className={cn("max-w-[45%] shrink-0 truncate text-(length:--t-meta) tabular-nums", needs || state === "running" ? "font-semibold text-(--text)" : "text-(--text2)")}>{meta}</span>
                </>
              ) : (
                <span className="min-w-0 flex-1">
                  <span className={cn("line-clamp-1 text-(length:--t-body) leading-5 font-medium [overflow-wrap:anywhere] max-[760px]:line-clamp-2 max-[760px]:leading-[22px]", needs ? "font-bold" : selected && "font-[650]")}>{title}</span>
                  <span className="block truncate text-(length:--t-meta) leading-[17px] text-(--text2) tabular-nums">
                    {/* Working is the one state in ink, over a progress line: the list never regroups to say it. */}
                    {working && <span className="font-semibold text-(--text)">Working{meta && " · "}</span>}
                    {meta}
                  </span>
                  {/* Out of flow, so a row keeps its height as turns start and end. */}
                  {working && <span aria-hidden className="progress-line absolute bottom-1 left-(--s5) w-16 max-[760px]:left-(--margin)" />}
                </span>
              )}
            </Link>
          )}
          {!renaming && (
            <Menu>
              <MenuTrigger render={<button type="button" aria-label={`More actions for ${title}`} className="absolute top-1/2 right-2 grid size-(--ctl) -translate-y-1/2 max-[760px]:size-11 place-items-center bg-(--press) text-(length:--t-body) opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100 data-popup-open:opacity-100 pointer-coarse:hidden" />}>⋯</MenuTrigger>
              <MenuContent align="end">{renderEntries(entries, false)}</MenuContent>
            </Menu>
          )}
        </div>
        {family && (
          // Its own full-height target: the title opens the chat, the count opens its family.
          <button type="button" aria-expanded={family.open} data-ui="row.family" tabIndex={-1} onClick={family.toggle}
            className={cn("min-w-11 shrink-0 px-(--s4) text-(length:--t-meta) tabular-nums hover:bg-(--press) hover:text-(--text)", family.open ? "font-bold text-(--text)" : "font-medium text-(--text2)")}>
            {plural(family.count, "chat")}
          </button>
        )}
      </RowContextMenuTrigger>
      <RowContextMenuContent>{renderEntries(entries, true)}</RowContextMenuContent>
    </RowContextMenu>
  )
}

// A family chat's way back up: the root the sidebar lists it under.
export function FromChat({ id }: { id: string }) {
  const { sessions } = useListedSessions()
  const root = buildList(sessions).rootOf.get(id)
  if (!root) return null
  return (
    <Link to="/sessions/$machine/$sessionId" params={{ machine: root.machine, sessionId: root.id }} search={true} data-ui="header.from-root"
      className={cn(quiet, "min-w-0 shrink-[2]")}><span className="truncate">from {shortTitle(root)}</span></Link>
  )
}
