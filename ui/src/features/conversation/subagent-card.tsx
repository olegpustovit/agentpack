import type { ReactNode } from "react"
import { clock } from "@/lib/goal"
import { useNow } from "@/lib/use-now"
import type { Subagent, ThreadItem } from "./model"

export function compactCount(value: number): string {
  return value >= 1000 ? `${(value / 1000).toFixed(value >= 10_000 ? 0 : 1)}k` : String(value)
}

export function subagentRunning(subagent: Subagent): boolean {
  return subagent.state !== "idle"
}

export function subagentPending(subagent: Subagent): ThreadItem | undefined {
  return subagent.thread.items.findLast((item) => {
    const data = item.kind === "permission" ? (item.data as { requestId?: string; resolved?: boolean; inactive?: boolean }) : undefined
    return Boolean(data?.requestId && !data.resolved && !data.inactive)
  })
}

function subagentTitle(subagent: Subagent, fallback?: string): string {
  return subagent.title || fallback || "Subagent"
}

// Summary line: "✓ 41s · 18 tools · 22k tokens" once done, live counters while running.
function subagentStats(subagent: Subagent, now: number): string {
  const end = subagent.endTs ?? now
  const parts = [
    subagent.startedTs !== undefined ? clock(Math.max(0, end - subagent.startedTs)) : undefined,
    // A helper chat's tools are in its own chat, not counted here.
    subagent.id.startsWith("helper:") ? undefined : `${subagent.tools} ${subagent.tools === 1 ? "tool" : "tools"}`,
    subagent.tokens ? `${compactCount(subagent.tokens)} tokens` : undefined,
  ]
  return parts.filter(Boolean).join(" · ")
}

const act = "min-h-(--ctl) shrink-0 text-(length:--t-meta) font-semibold text-(--text) underline-offset-4 hover:underline"

// Shown where the subagent was spawned. Approvals it waits on render inside the card.
export function SubagentCard({
  subagent,
  toolTitle,
  renderPermission,
  onOpen,
  onStop,
}: {
  subagent: Subagent
  toolTitle?: string
  renderPermission: (item: ThreadItem) => ReactNode
  onOpen?: () => void
  onStop?: () => void
}) {
  const running = subagentRunning(subagent)
  const now = useNow(running)
  const pending = subagentPending(subagent)
  const title = subagentTitle(subagent, toolTitle)
  const failed = subagent.stopReason === "error"
  const cancelled = subagent.stopReason === "cancelled"
  return (
    <div data-slot="subagent-card" data-state={pending ? "requires_action" : subagent.state} className="border-s-2 border-(--edge) ps-(--s5)">
      <div className="flex min-h-(--row-list) items-center gap-(--s5)">
        <div className="min-w-0 flex-1">
          <p className="truncate text-(length:--t-body) font-semibold text-(--text)">{title}</p>
          <p className="truncate text-(length:--t-meta) text-(--text2) tabular-nums">
            {[running ? (subagent.lastTool ? `now: ${subagent.lastTool}` : "working") : failed ? "failed" : cancelled ? "stopped" : "done", subagentStats(subagent, now)].filter(Boolean).join(" · ")}
          </p>
        </div>
        {running && onStop && subagent.cancellable && <button type="button" aria-label={`Stop ${title}`} className={act} onClick={onStop}>Stop</button>}
        {onOpen && <button type="button" aria-label={`Open ${title}`} className={act} onClick={onOpen}>Open</button>}
      </div>
      {pending && <div className="py-(--s3)">{renderPermission(pending)}</div>}
    </div>
  )
}
