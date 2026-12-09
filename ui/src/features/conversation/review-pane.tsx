import { contextActions, copyAction } from "@/components/kit/context-actions"
import { useEffect, useRef, useState } from "react"
import { Pending } from "@/components/kit/feedback"
import { word } from "@/features/sessions/galley"
import { Button } from "@/components/ui/button"
import type { SessionInfo } from "@/lib/api-types"
import { harnessName, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import type { ThreadState } from "./model"
import { fileLabel, groupByPath, listDiffChanges, reviewPrompt, type ReviewComment } from "./diff-summary"
import { ToolDiffBody } from "./tool-diff"

type Draft = ReviewComment & { key: string }

function scrollFileIntoView(container: HTMLElement | null, path: string, instant = false) {
  if (!container) return
  const target = Array.from(container.querySelectorAll<HTMLElement>('[data-slot="review-file"]')).find((node) => node.dataset.file === path)
  if (!target) return
  const reduced = instant || matchMedia("(prefers-reduced-motion: reduce)").matches
  target.scrollIntoView({ block: "start", behavior: reduced ? "auto" : "smooth" })
}

// Full-width diff review over the chat pane; keeps the chat mounted beneath so scroll position survives.
export function ReviewPane({
  thread,
  info,
  initialFile,
  onSelectFile,
  onClose,
  readOnly,
  onSendComments,
  sendingComments,
}: {
  thread: ThreadState
  info?: SessionInfo
  initialFile?: string
  onSelectFile?: (path: string) => void
  onClose: () => void
  readOnly?: boolean
  onSendComments?: (text: string, sent: () => void) => void
  sendingComments?: boolean
}) {
  const all = listDiffChanges(thread.items)
  const [selected, setSelected] = useState<string | undefined>(initialFile)
  const [syncedFile, setSyncedFile] = useState<string | undefined>(initialFile)
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})
  const [comments, setComments] = useState<Draft[]>([])
  const [editing, setEditing] = useState<Draft>()
  const [submitted, setSubmitted] = useState<Draft[]>([])
  const diffsRef = useRef<HTMLDivElement>(null)

  if (initialFile !== syncedFile) {
    setSyncedFile(initialFile)
    if (initialFile) {
      setSelected(initialFile)
      setCollapsed((current) => (current[initialFile] ? { ...current, [initialFile]: false } : current))
    }
  }

  const files = groupByPath(all)
  const activeFile = files.some((file) => file.path === selected) ? selected : files[0]?.path
  const totalAdd = files.reduce((sum, file) => sum + file.add, 0)
  const totalDel = files.reduce((sum, file) => sum + file.del, 0)
  const agentName = info ? harnessName(info.harness) : "the agent"
  const sendable = sendingComments ? comments.filter((comment) => !submitted.includes(comment)) : comments

  function selectFile(path: string, instant = false) {
    setSelected(path)
    setCollapsed((current) => (current[path] ? { ...current, [path]: false } : current))
    onSelectFile?.(path)
    requestAnimationFrame(() => scrollFileIntoView(diffsRef.current, path, instant))
  }

  useEffect(() => {
    diffsRef.current?.focus({ preventScroll: true })
  }, [])

  useEffect(() => {
    if (!initialFile) return
    const frame = requestAnimationFrame(() => scrollFileIntoView(diffsRef.current, initialFile, true))
    return () => cancelAnimationFrame(frame)
  }, [initialFile])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.repeat || event.isComposing) return
      if (event.metaKey || event.ctrlKey || event.altKey) return
      const target = event.target instanceof Element ? event.target : undefined
      if (target?.closest("[role=dialog], [role=alertdialog], [role=menu], .xterm, input, textarea, select, [contenteditable='true']")) return
      if (event.key === "Escape") {
        event.preventDefault()
        onClose()
        return
      }
      if (files.length === 0) return
      const index = Math.max(0, files.findIndex((file) => file.path === activeFile))
      if (event.key === "j" || event.key === "]") {
        event.preventDefault()
        const next = files[Math.min(files.length - 1, index + 1)]
        if (next) selectFile(next.path)
      } else if (event.key === "k" || event.key === "[") {
        event.preventDefault()
        const prev = files[Math.max(0, index - 1)]
        if (prev) selectFile(prev.path)
      }
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [activeFile, files, onClose, onSelectFile])

  function saveDraft() {
    if (!editing) return
    const rest = comments.filter((comment) => comment.key !== editing.key)
    setComments(editing.text.trim() ? [...rest, editing] : rest)
    setEditing(undefined)
  }

  function draftFor(key: string) {
    if (editing?.key === key) {
      return (
        <div data-slot="diff-comment-draft" className="mx-(--s2) my-(--s2) flex flex-col gap-(--s2)  border-[0.5px] border-(--sep) bg-(--window) p-(--s3)">
          <textarea
            aria-label={`Comment on ${editing.path}:${editing.line}`}
            rows={2}
            autoFocus
            value={editing.text}
            className="min-h-(--row-h) w-full resize-y  border-[0.5px] border-(--sep) bg-(--control) px-(--s3) py-(--s2) text-(length:--fs-sm) text-(--fg) outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
            onChange={(event) => setEditing({ ...editing, text: event.currentTarget.value })}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault()
                event.stopPropagation()
                setEditing(undefined)
              }
              if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                event.preventDefault()
                saveDraft()
              }
            }}
          />
          <div className="flex items-center justify-end gap-(--s2)">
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
    const saved = comments.find((comment) => comment.key === key)
    if (!saved) return undefined
    return (
      <div data-slot="diff-comment" className="mx-(--s2) my-(--s1) flex items-start gap-(--s2)  border-[0.5px] border-(--sep) bg-(--window) px-(--s3) py-(--s2) text-(length:--fs-sm) text-(--fg)">
        <Pending pending={Boolean(sendingComments && submitted.includes(saved))} className="min-w-0 flex-1 whitespace-pre-wrap break-words">{saved.text}</Pending>
        <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(saved)}>
          Edit
        </Button>
        <Button type="button" size="sm" variant="ghost" onClick={() => setComments(comments.filter((comment) => comment.key !== key))}>
          Remove
        </Button>
      </div>
    )
  }

  return (
    <section {...contextActions(() => [])} data-slot="review-pane" aria-label="Review changes" className="absolute inset-0 z-40 grid grid-rows-[auto_minmax(0,1fr)] bg-(--page)">
      <header className="px-(--origin)">
        <div className="flex min-h-10 w-full max-w-(--measure) flex-wrap items-center gap-4">
        <h2 className="flex min-w-0 flex-1 items-baseline gap-3 text-(length:--t-head) font-[650] tracking-[-.015em]">
          <span className="truncate">{plural(files.length, "file")} changed</span>
          {files.length > 0 && (
            <span className="shrink-0 font-(family-name:--mono) text-(length:--t-meta) font-normal tracking-normal tabular-nums">
              <span className="text-(--text2)">+{totalAdd} −{totalDel}</span>
            </span>
          )}
        </h2>
        {comments.length > 0 && (
          <Button
            type="button"
            size="sm"
            variant="primary"
            data-ui="review.send-comments"
            disabled={readOnly || !onSendComments}
            onClick={() => {
              if (!sendable.length) return
              setSubmitted(sendable)
              onSendComments?.(reviewPrompt(sendable), () => setComments((current) => current.filter((comment) => !sendable.includes(comment))))
            }}
          >
            Send {comments.length} {comments.length === 1 ? "comment" : "comments"} to {agentName}
          </Button>
        )}
        <button type="button" data-ui="review.done" onClick={onClose} className={cn(word, "self-center")}>Done</button>
        </div>
      </header>
        <div ref={diffsRef} tabIndex={0} data-slot="review-diffs" aria-label="File diffs" className="min-h-0 overflow-auto px-(--origin) pb-10">
          <div className="w-full max-w-(--measure)">
          {files.length === 0 ? (
            <p className="py-(--s7) text-center text-(length:--fs-sm) text-(--fg3)">No changes.</p>
          ) : files.map((file) => {
            const { name, folder } = fileLabel(file.path, info?.directory)
            const open = !collapsed[file.path]
            const blocks = all.filter((change) => change.path === file.path).map((change) => change.block)
            return (
              <details
                key={file.path}
                open={open}
                data-slot="review-file"
                data-file={file.path}
                {...contextActions(() => [
                  { label: open ? "Collapse" : "Expand", run: () => setCollapsed((current) => ({ ...current, [file.path]: open })) },
                  copyAction("Copy path", file.path),
                ])}
                className="mb-6 scroll-mt-2"
              >
                <summary
                  onClick={(event) => {
                    event.preventDefault()
                    setCollapsed((current) => ({ ...current, [file.path]: open }))
                  }}
                  className={cn(
                    "sticky top-0 z-10 flex min-h-(--ctl) cursor-pointer list-none items-center gap-3 bg-(--bg) text-(length:--t-body) [&::-webkit-details-marker]:hidden",
                  )}
                >
                  <span className="shrink-0 font-medium text-(--fg)">{name}</span>
                  {folder && <span className="min-w-0 truncate text-(--fg2)">{folder}</span>}
                  <span className="ml-auto shrink-0 font-(family-name:--mono) text-(length:--fs-xs) tabular-nums">
                    <span className="text-(--ok-word)">+{file.add}</span> <span className="text-(--danger-word)">−{file.del}</span>
                  </span>
                </summary>
                {open && (
                  // shortcut: line numbers count from the start of each edit, because ACP diffs carry no file offset;
                  // switch to file lines once the gateway records where each edit starts.
                  <ToolDiffBody
                    content={blocks}
                    review={{
                      onComment: (key, target) => {
                        const full = `${file.path}#${key}`
                        setEditing({ key: full, ...target, text: comments.find((comment) => comment.key === full)?.text ?? "" })
                      },
                      after: (key) => draftFor(`${file.path}#${key}`),
                    }}
                  />
                )}
              </details>
            )
          })}
          </div>
        </div>
    </section>
  )
}
