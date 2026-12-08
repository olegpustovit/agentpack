import { useState, type ReactNode } from "react"
import { Section } from "@/components/kit/data"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton } from "@/components/kit/overlays"
import { api, errorText } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { harnessName } from "@/lib/format"
import { hud } from "@/lib/hud"
import { cn } from "@/lib/utils"
import { word } from "@/features/sessions/galley"
import type { ThreadState } from "./model"
import { groupByPath, listDiffChanges } from "./diff-summary"
import { SessionGitSection } from "@/features/git-identities/commits-as"

// The right side holds changed files (opening full-width Review) and branch/git actions.
export function ConversationInspector({
  thread,
  info,
  machine,
  open,
  onClose,
  offline = false,
  sessionId,
  readOnly,
  onOpenReview,
  git,
}: {
  thread: ThreadState
  info?: SessionInfo
  machine: string
  open: boolean
  onClose?: () => void
  offline?: boolean
  sessionId?: string
  readOnly?: boolean
  onOpenReview?: (path: string) => void
  /** The Branch section. */
  git?: ReactNode
}) {
  const all = listDiffChanges(thread.items)
  const [confirming, setConfirming] = useState<{ turn: number; paths: string[] }>()
  const [revertError, setRevertError] = useState<{ turn: number; message: string }>()
  const lastTurn = Math.max(0, ...all.map((change) => change.turn))
  const changes = groupByPath(all)
  const lastTurnPaths = groupByPath(all.filter((change) => change.turn === lastTurn)).map((change) => change.path)
  const agentName = info ? harnessName(info.harness) : "the agent"
  return (
    <aside
      data-slot="conversation-inspector"
      aria-label="Inspector"
      hidden={!open}
      className={cn(
        "w-72 shrink-0 flex-col overflow-auto bg-(--surface) p-0",
        open ? "flex" : "hidden",
        open && "max-[1040px]:absolute max-[1040px]:inset-y-0 max-[1040px]:right-0 max-[1040px]:z-30 max-[1040px]:max-w-[calc(100vw-64px)]",
      )}
    >
      {/* Closes where it opened from: More is far from the panel, and covered by it on a narrow window. */}
      {onClose && <button type="button" className={cn(word, "self-end px-(--s5)")} onClick={onClose}>Hide details</button>}
      {/* Xcode-style inspector: dividers run the full width between sections, never above the first one,
          and every section carries the same inset, so the column reads as one ruled list. */}
      <div id="conversation-inspector-content" className="flex min-w-0 flex-col text-(length:--fs-sm) [&>*]:px-(--s5) [&>section]:py-(--s5) [&>section:first-of-type]:pt-(--s6)">
        {all.length > 0 && (
          <Section title={`Changes · ${changes.length}`} action={lastTurn > 0 && sessionId && !readOnly ? (
            <Menu>
              <MenuTrigger render={<RowMoreButton aria-label="Changes actions" className="opacity-100" />} />
              <MenuContent align="end">
                <MenuItem data-ui="panel.revert" onClick={() => setConfirming({ turn: lastTurn, paths: lastTurnPaths })}>Revert turn {lastTurn}…</MenuItem>
              </MenuContent>
            </Menu>
          ) : undefined}>
            <div className="flex flex-col gap-(--s3)">
              <ul className="-mx-(--s2) flex flex-col">
                {changes.map((change) => (
                  <li key={change.path}>
                    <button
                      type="button"
                      data-ui="panel.file"
                      title={change.path}
                      className="flex w-full min-w-0 min-h-(--ctl) items-center gap-(--s2) px-(--s2) text-left hover:bg-(--hover)"
                      onClick={() => onOpenReview?.(change.path)}
                    >
                      {/* Name first; the folder is context, cut from the start when it is long. */}
                      <span className="flex min-w-0 flex-1 items-baseline gap-(--s2)">
                        <span className="shrink-0">{change.path.split("/").pop()}</span>
                        <span className="min-w-0 truncate text-(length:--fs-xs) text-(--fg3) [direction:rtl]">{change.path.split("/").slice(0, -1).join("/")}</span>
                      </span>
                      <span className="shrink-0 text-(length:--fs-xs) tabular-nums">
                        <span className="text-(--ok-word)">+{change.add}</span> <span className="text-(--danger-word)">−{change.del}</span>
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
              {lastTurn > 0 && sessionId && (
                <>
                  {revertError?.turn === lastTurn && <p role="alert" className="text-(length:--fs-sm) text-(--danger-word)">{revertError.message} Open the file diff to review the changes.</p>}
                  <ConfirmAlert open={!!confirming} onOpenChange={(open) => !open && setConfirming(undefined)}>
                    {confirming && (
                      <ConfirmAlertContent
                        title={`Revert turn ${confirming.turn}?`}
                        description={(
                          <>
                            Restores these files. If they changed since this turn, review the diff before trying again.
                            <span className="mt-(--s2) block max-h-[25dvh] overflow-auto text-left [overflow-wrap:anywhere]">
                              {confirming.paths.map((path) => <span key={path} className="block">{path}</span>)}
                            </span>
                          </>
                        )}
                        destructiveLabel="Revert"
                        onConfirm={() => {
                          setConfirming(undefined)
                          setRevertError(undefined)
                          api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/revert`, { machine, method: "POST", body: { turn: confirming.turn } }).then(
                            () => hud.success(`Reverted turn ${confirming.turn}`),
                            (error: unknown) =>
                              setRevertError({ turn: confirming.turn, message: errorText(error, "Couldn't revert this turn.") }),
                          )
                        }}
                      />
                    )}
                  </ConfirmAlert>
                </>
              )}
            </div>
          </Section>
        )}
        {git}
        {all.length === 0 && !git && <p className="py-(--s6) text-center text-(--fg3)">Files {agentName} edits appear here.</p>}
        {sessionId && info?.transport === "acp" && !offline && <SessionGitSection machine={machine} sessionId={sessionId} readOnly={readOnly} />}
      </div>
    </aside>
  )
}
