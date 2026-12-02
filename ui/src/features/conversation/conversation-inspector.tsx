import { lazy, Suspense, useState, type CSSProperties, type ReactNode } from "react"
import { FileCode2 } from "lucide-react"
import { Section } from "@/components/kit/data"
import { Button } from "@/components/ui/button"
import { ConfirmAlert, ConfirmAlertContent, Sheet, SheetContent, SheetTitle } from "@/components/kit/overlays"
import { api, errorText } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { harnessName } from "@/lib/format"
import { hud } from "@/lib/hud"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { cn } from "@/lib/utils"
import type { ThreadState } from "./model"
import { groupByPath, listDiffChanges, reviewPrompt, type ReviewComment } from "./diff-summary"
import { SessionGitSection } from "@/features/git-identities/commits-as"

const ToolDiffBody = lazy(() => import("./tool-diff").then((module) => ({ default: module.ToolDiffBody })))

type Draft = ReviewComment & { key: string }

// The right side is the work's diff and branch. Model, context, goal and subagents live in the composer and the thread.
export function ConversationInspector({
  thread,
  info,
  machine,
  open,
  sessionId,
  readOnly,
  onSendComments,
  sendingComments,
  git,
}: {
  thread: ThreadState
  info?: SessionInfo
  machine: string
  open: boolean
  sessionId?: string
  readOnly?: boolean
  onSendComments?: (text: string, sent: () => void) => void
  sendingComments?: boolean
  /** The Branch section. */
  git?: ReactNode
}) {
  const all = listDiffChanges(thread.items)
  const [scope, setScope] = useState<"turn" | "all">("turn")
  const [confirming, setConfirming] = useState<{ turn: number; paths: string[] }>()
  const [revertError, setRevertError] = useState<{ turn: number; message: string }>()
  const lastTurn = Math.max(0, ...all.map((c) => c.turn))
  const scoped = scope === "turn" ? all.filter((c) => c.turn === lastTurn) : all
  const changes = groupByPath(scoped)
  // The selected file's edits in scope; switching scope away from it closes the review.
  const [selected, setSelected] = useState<string>()
  const [quickLook, setQuickLook] = useState(false)
  const selectedBlocks = scoped.filter((c) => c.path === selected).map((c) => c.block)
  const reviewing = selectedBlocks.length > 0
  // Drafts are pane state: the pane is keyed by session, so they never leak between sessions.
  const [comments, setComments] = useState<Draft[]>([])
  const [editing, setEditing] = useState<Draft>()
  const agentName = info ? harnessName(info.harness) : "the agent"
  const canSendComments = Boolean(onSendComments) && comments.length > 0 && !readOnly && !thread.needs_you && !sendingComments
  function saveDraft() {
    if (!editing) return
    const rest = comments.filter((c) => c.key !== editing.key)
    setComments(editing.text.trim() ? [...rest, editing] : rest)
    setEditing(undefined)
  }
  function draftFor(key: string) {
    if (editing?.key === key) {
      return (
        <div data-slot="diff-comment-draft" className="mx-(--s2) my-(--s2) flex flex-col gap-(--s2) rounded-(--r-pop) border-[0.5px] border-(--sep) bg-(--window) p-(--s3)">
          <textarea
            aria-label={`Comment on ${editing.path}:${editing.line}`}
            rows={2}
            autoFocus
            value={editing.text}
            className="min-h-12 w-full resize-y rounded-(--r-ctl) border-[0.5px] border-(--sep) bg-(--control) px-(--s3) py-(--s2) text-(length:--fs-sm) text-(--fg) outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
            onChange={(event) => setEditing({ ...editing, text: event.currentTarget.value })}
            onKeyDown={(event) => {
              if (event.key === "Escape") setEditing(undefined)
              if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                event.preventDefault()
                saveDraft()
              }
            }}
          />
          <div className="flex items-center justify-end gap-(--s2)">
            <span className="mr-auto text-(length:--fs-xs) text-(--fg2)">Comments go to {agentName} together.</span>
            <Button type="button" size="sm" onClick={() => setEditing(undefined)}>
              Cancel
            </Button>
            <Button type="button" size="sm" variant="primary" disabled={!editing.text.trim()} onClick={saveDraft}>
              Add comment
            </Button>
          </div>
        </div>
      )
    }
    const saved = comments.find((c) => c.key === key)
    if (!saved) return undefined
    return (
      <div data-slot="diff-comment" className="mx-(--s2) my-(--s1) flex items-start gap-(--s2) rounded-(--r-pop) border-[0.5px] border-(--sep) bg-(--window) px-(--s3) py-(--s2) text-(length:--fs-sm) text-(--fg)">
        <p className="min-w-0 flex-1 whitespace-pre-wrap break-words">{saved.text}</p>
        <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(saved)}>
          Edit
        </Button>
        <Button type="button" size="sm" variant="ghost" onClick={() => setComments(comments.filter((c) => c.key !== key))}>
          Remove
        </Button>
      </div>
    )
  }
  return (
    <aside
      data-slot="conversation-inspector"
      aria-label="Changes"
      hidden={!open}
      className={cn(
        "shrink-0 flex-col overflow-auto border-l-[0.5px] border-(--sep) bg-(--page) w-(--inspector-w) p-0",
        open ? "flex" : "hidden",
        open && "max-[1040px]:absolute max-[1040px]:inset-y-0 max-[1040px]:right-0 max-[1040px]:z-30 max-[1040px]:max-w-[calc(100vw-64px)]",
      )}
      style={{ "--inspector-w": reviewing ? "480px" : "272px" } as CSSProperties}
    >
      {/* Xcode-style inspector: dividers run the full width between sections, never above the first one,
          and every section carries the same inset, so the column reads as one ruled list. */}
      <div id="conversation-inspector-content" className="flex min-w-0 flex-col text-(length:--fs-sm) [&>*]:px-(--s5) [&>section]:py-(--s5) [&>section:first-of-type]:border-t-0 [&>section:first-of-type]:pt-(--s6)">
        {all.length > 0 && (
          <Section title={`Changes · ${changes.length}`} action={(
            <SegmentedControl data-ui="panel.scope" aria-label="Changes scope" value={[scope]} onValueChange={(v) => v[0] && setScope(v[0] as "turn" | "all")}>
              <SegmentedControlItem value="turn">{lastTurn > 0 ? `Turn ${lastTurn}` : "Latest"}</SegmentedControlItem>
              <SegmentedControlItem value="all">All</SegmentedControlItem>
            </SegmentedControl>
          )}>
            <div className="flex flex-col gap-(--s3)">
              <ul className="-mx-(--s2) flex flex-col">
                {changes.map((change) => (
                    <li key={change.path}>
                      <button
                        type="button"
                        data-ui="panel.file"
                        title={change.path}
                        aria-pressed={reviewing && selected === change.path}
                        className="flex w-full min-w-0 items-center gap-(--s2) rounded-(--r-row) px-(--s2) py-(--s1) text-left hover:bg-(--hover) aria-pressed:bg-(--sel-inactive)"
                        onClick={() => {
                          if (reviewing && selected === change.path) {
                            setSelected(undefined)
                            return
                          }
                          setSelected(change.path)
                          setEditing(undefined)
                          const target = document.getElementById(change.anchor)
                          target?.scrollIntoView({ behavior: "smooth", block: "center" })
                        }}
                      >
                        <FileCode2 aria-hidden className="size-(--s4) shrink-0 text-(--fg3)" />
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
              {reviewing && (
                // shortcut: line numbers count from the start of each edit, because ACP diffs carry no file offset;
                // switch to file lines once the gateway records where each edit starts.
                <div data-slot="inspector-diff">
                  <Button type="button" size="sm" variant="ghost" data-ui="panel.quick-look" onClick={() => setQuickLook(true)}>Quick Look</Button>
                  <Suspense>
                    <ToolDiffBody
                      content={selectedBlocks}
                      // Line keys count blocks within this view, so they are qualified by scope and file.
                      review={{
                        onComment: (key, target) => {
                          const full = `${scope}:${selected}#${key}`
                          setEditing({ key: full, ...target, text: comments.find((c) => c.key === full)?.text ?? "" })
                        },
                        after: (key) => draftFor(`${scope}:${selected}#${key}`),
                      }}
                    />
                  </Suspense>
                </div>
              )}
              <Sheet open={quickLook && reviewing} onOpenChange={setQuickLook}>
                {quickLook && reviewing && (
                  <SheetContent className="w-[min(88vw,800px)]">
                    <SheetTitle>Quick Look</SheetTitle>
                    <p className="text-(length:--fs-sm) text-(--fg2) [overflow-wrap:anywhere]">{selected}</p>
                    <Suspense><ToolDiffBody content={selectedBlocks} /></Suspense>
                  </SheetContent>
                )}
              </Sheet>
              {comments.length > 0 && (
                <div className="flex justify-end">
                  <Button
                    type="button"
                    size="sm"
                    variant="primary"
                    data-ui="panel.send-comments"
                    disabled={!canSendComments}
                    onClick={() => onSendComments?.(reviewPrompt(comments), () => setComments([]))}
                  >
                    Send {comments.length} {comments.length === 1 ? "comment" : "comments"} to {agentName}
                  </Button>
                </div>
              )}
              {scope === "turn" && lastTurn > 0 && sessionId && (
                <>
                  <Button type="button" size="sm" variant="ghost" className="self-start" data-ui="panel.revert" disabled={readOnly} onClick={() => setConfirming({ turn: lastTurn, paths: changes.map((change) => change.path) })}>
                    Revert turn {lastTurn}…
                  </Button>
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
        {sessionId && info?.transport === "acp" && <SessionGitSection machine={machine} sessionId={sessionId} readOnly={readOnly} />}
      </div>
    </aside>
  )
}
