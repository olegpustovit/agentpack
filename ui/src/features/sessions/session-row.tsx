import { useOwner } from "@/features/threads/queries"
import { actionGroups, contextActions, type ContextAction } from "@/components/kit/context-actions"
import { Fragment, type MouseEvent } from "react"
import { Link } from "@tanstack/react-router"
import { Pending, Working } from "@/components/kit/feedback"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { harnessName, plural, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { buildList, lastActivity, rowKey, sessionLabel, shortTitle, type ListedSession } from "./group"
import { useListedSessions } from "./queries"
import { InlineRename } from "./inline-rename"
import { openWaits, sessionGlyphState, sessionStatusWord, waitingWord } from "./session-status"
import { quiet } from "./galley"
import { sessionMenuActions, type RowActions } from "./context-actions"
import { sessionRules } from "./rules"

function renderEntries(entries: ContextAction[]) {
  return actionGroups(entries).map((group, index) => <Fragment key={group[0]!.label}>
    {index > 0 && <DropdownMenuSeparator />}
    {group.map((entry) => <MenuItem key={entry.label} danger={entry.danger} shortcut={entry.shortcut} onClick={entry.run} data-ui={entry.ui}
      {...(entry.checked === undefined ? {} : { role: "menuitemcheckbox", "aria-checked": entry.checked })}>
      {entry.checked === undefined ? entry.label : entry.label + (entry.checked ? ": on" : ": off")}
    </MenuItem>)}
  </Fragment>)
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
  const state = sessionGlyphState(session)
  const minute = useNow(true, 60_000)
  const needs = state === "needsYou"
  const working = (state === "running" || state === "restarting") && !stopping
  const pending = state === "starting" || stopping || Boolean(session.pendingIntents)
  const since = Date.parse(session.last_used ?? session.started_at ?? "") || undefined
  const child = via !== undefined
  const at = lastActivity(session)
  const status = sessionStatusWord(session, stopping)
  const word = needs ? "needs you"
    : state === "waiting" ? waitingWord(openWaits(session, minute), minute)?.toLowerCase()
    // An ended chat says when, not "Stopped": the next message resumes it. A stopped terminal says so.
    : status ? status.toLowerCase() : at && shortAge(new Date(at), minute)
  // A build is anonymous work; the personal agent that started it is named, never drawn.
  const by = useOwner(session.id)?.name
  const meta = child ? [needs ? word : undefined, harnessName(session.harness), !needs && !working ? started ?? word : undefined, via && `via ${via}`].filter(Boolean).join(" · ")
    : [working ? undefined : word, harnessName(session.harness), machine, by && `for ${by}`].filter(Boolean).join(" · ")
  const entries = sessionMenuActions(session, selected, actions)

  function onDoubleClick(event: MouseEvent<HTMLElement>) {
    if (!sessionRules(session).rename) return
    event.preventDefault()
    actions.rename()
  }

  return (
    <div className="group/row relative flex select-none" {...contextActions(() => entries)} onDoubleClick={onDoubleClick}>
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
              search={(prev: Record<string, unknown>) => ({ ...prev, sub: undefined, new: undefined, with: undefined, machine: undefined, folder: undefined, launch: undefined })}
              aria-current={selected ? "true" : undefined}
              aria-description={child && working ? "Working" : undefined}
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
                  <span className={cn("min-w-0 flex-1 truncate text-(length:--t-body)", needs ? "font-bold" : selected && "font-[650]")}><Pending pending={pending}>{title}</Pending></span>
                  <span className={cn("flex max-w-[45%] shrink-0 items-center gap-(--s2) text-(length:--t-meta) tabular-nums", needs ? "font-semibold text-(--text)" : "text-(--text2)")}>
                    {working && <Working label="Working" hideLabel hideElapsed className="shrink-0" />}
                    <span className="truncate">{meta}</span>
                  </span>
                </>
              ) : (
                <div className="min-w-0 flex-1">
                  <span className={cn("line-clamp-1 text-(length:--t-body) leading-5 font-medium [overflow-wrap:anywhere] max-[760px]:line-clamp-2 max-[760px]:leading-[22px]", needs ? "font-bold" : selected && "font-[650]")}><Pending pending={pending}>{title}</Pending></span>
                  <div className="flex items-center gap-(--s2) text-(length:--t-meta) leading-[17px] text-(--text2) tabular-nums">
                    {working && <Working label="Working" since={since} hideLabel />}
                    <span className="truncate">{meta}</span>
                  </div>
                </div>
              )}
            </Link>
          )}
          {!renaming && (
            <Menu>
              <MenuTrigger render={<button type="button" aria-label={`More actions for ${title}`} className="absolute top-1/2 right-2 grid size-(--ctl) -translate-y-1/2 max-[760px]:size-11 place-items-center bg-(--press) text-(length:--t-body) opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100 data-popup-open:opacity-100 pointer-coarse:hidden" />}>⋯</MenuTrigger>
              <MenuContent align="end">{renderEntries(entries)}</MenuContent>
            </Menu>
          )}
        </div>
        {family && (
          // Its own full-height target: the title opens the chat, the count opens its family.
          <button type="button" aria-expanded={family.open} data-ui="row.family" onClick={family.toggle}
            className={cn("min-w-11 shrink-0 px-(--s4) text-(length:--t-meta) tabular-nums hover:bg-(--press) hover:text-(--text)", family.open ? "font-bold text-(--text)" : "font-medium text-(--text2)")}>
            {plural(family.count, "chat")}
          </button>
        )}
    </div>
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
