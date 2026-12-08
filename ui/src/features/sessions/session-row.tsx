import { useOwner } from "@/features/threads/queries"
import type { KeyboardEvent, MouseEvent } from "react"
import { Link } from "@tanstack/react-router"
import { copyText } from "@/lib/hud"
import { Menu, MenuContent, MenuItem, MenuTrigger, RowContextMenu, RowContextMenuContent, RowContextMenuItem, RowContextMenuTrigger } from "@/components/kit/overlays"
import { ContextMenuSeparator } from "@/components/ui/context-menu"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { basename, plural, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { projectDirectory } from "./git"
import { lastActivity, rowKey, sessionLabel, type ListedSession } from "./group"
import { InlineRename } from "./inline-rename"
import { openWaits, sessionGlyphState, sessionStatusWord, useSteadyGlyph, waitingWord } from "./session-status"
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

// A title and one line of words: state first, then where. The lime bar is the only decoration.
export function SessionRow({ session, selected, tabStop, stopping, helpers = 0, machine, actions, renaming = false, onRenameEnd }: {
  session: ListedSession
  selected: boolean
  tabStop: boolean
  stopping: boolean
  /** Live subagents and helper chats under this build. */
  helpers?: number
  /** Named only when it is not this machine. */
  machine?: string
  actions: RowActions
  renaming?: boolean
  onRenameEnd?: () => void
}) {
  const state = useSteadyGlyph(sessionGlyphState(session), session.transport === "acp")
  const minute = useNow(true, 60_000)
  const needs = state === "needsYou"
  const at = lastActivity(session)
  const word = needs ? "needs you"
    : stopping ? "stopping"
    // The group heading already says working.
    : state === "running" ? undefined
    : state === "starting" ? "starting"
    : state === "waiting" ? waitingWord(openWaits(session, minute), minute)?.toLowerCase()
    : sessionStatusWord(session, stopping)?.toLowerCase() ?? (at && shortAge(new Date(at), minute))
  // A build is anonymous work; the personal agent that started it is named, never drawn.
  const by = useOwner(session.id)?.name
  const meta = [needs ? undefined : word, helpers ? plural(helpers, "helper") : undefined, basename(projectDirectory(session)), machine, by && `for ${by}`].filter(Boolean).join(" · ")
  const entries = menuEntries(session, selected, actions)

  function onDoubleClick(event: MouseEvent<HTMLElement>) {
    if (!sessionRules(session).rename) return
    event.preventDefault()
    actions.rename()
  }

  return (
    <RowContextMenu>
      <RowContextMenuTrigger render={<div className="group/row relative" onKeyDown={openFromKeyboard} onDoubleClick={onDoubleClick} />}>
        {(needs || selected) && <span aria-hidden data-motion={needs ? "needs" : undefined} className={cn("absolute inset-y-0.5 left-0", needs ? "w-1.5 bg-(--signal)" : "w-[3px] bg-(--text)")} />}
        {renaming ? (
          <div className="flex min-h-(--row-list) items-center px-(--s5) max-[760px]:px-(--margin)">
            <InlineRename row={session} onDone={() => onRenameEnd?.()} onCancel={() => onRenameEnd?.()} />
          </div>
        ) : (
          <Link
            to="/sessions/$machine/$sessionId"
            params={{ machine: session.machine, sessionId: session.id }}
            search={(prev: Record<string, unknown>) => ({ ...prev, sub: undefined, new: undefined, with: undefined, machine: undefined, folder: undefined })}
            aria-current={selected ? "true" : undefined}
            tabIndex={tabStop ? 0 : -1}
            data-row-key={rowKey(session)}
            // The terminal leaves focus on a keyboard-focused row (terminal-session.ts).
            data-source-row
            data-ui="row.open"
            className="flex min-h-(--row-list) items-center gap-(--s4) px-(--s5) max-[760px]:px-(--margin) max-[760px]:py-2 hover:bg-(--press) focus-visible:bg-(--press)"
          >
            <span className="min-w-0 flex-1">
            <span className={cn("line-clamp-1 text-(length:--t-body) leading-5 font-medium [overflow-wrap:anywhere] max-[760px]:line-clamp-2 max-[760px]:leading-[22px]", needs ? "font-bold" : selected && "font-[650]")}>{sessionLabel(session)}</span>
            <span className="block truncate text-(length:--t-meta) leading-[17px] text-(--text2) tabular-nums">
              {meta}
            </span>
            </span>
          </Link>
        )}
        {!renaming && (
          <Menu>
            <MenuTrigger render={<button type="button" aria-label={`More actions for ${sessionLabel(session)}`} className="absolute top-1/2 right-2 grid size-(--ctl) -translate-y-1/2 max-[760px]:size-11 place-items-center bg-(--press) text-(length:--t-body) opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100 data-popup-open:opacity-100 pointer-coarse:hidden" />}>⋯</MenuTrigger>
            <MenuContent align="end">{renderEntries(entries, false)}</MenuContent>
          </Menu>
        )}
      </RowContextMenuTrigger>
      <RowContextMenuContent>{renderEntries(entries, true)}</RowContextMenuContent>
    </RowContextMenu>
  )
}
