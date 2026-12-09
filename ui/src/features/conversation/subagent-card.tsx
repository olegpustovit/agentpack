import type { ReactNode } from "react"
import { harnessName } from "@/lib/format"
import { clock } from "@/lib/goal"
import { Working } from "@/components/kit/feedback"
import { quiet, word } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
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

function subagentStats(subagent: Subagent): string {
  const end = subagent.endTs
  const parts = [
    subagent.startedTs !== undefined && end !== undefined ? clock(Math.max(0, end - subagent.startedTs)) : undefined,
    // A helper chat's tools are in its own chat, not counted here.
    subagent.id.startsWith("helper:") ? undefined : `${subagent.tools} ${subagent.tools === 1 ? "tool" : "tools"}`,
    subagent.tokens ? `${compactCount(subagent.tokens)} tokens` : undefined,
  ]
  return parts.filter(Boolean).join(" · ")
}


// Shown where the subagent was spawned. Approvals it waits on render inside the card.
export function SubagentCard({
  subagent,
  parentHarness,
  toolTitle,
  renderPermission,
  onOpen,
  onStop,
}: {
  subagent: Subagent
  parentHarness?: string
  toolTitle?: string
  renderPermission: (item: ThreadItem) => ReactNode
  onOpen?: () => void
  onStop?: () => void
}) {
  const running = subagentRunning(subagent)
  const pending = subagentPending(subagent)
  const title = subagentTitle(subagent, toolTitle)
  const harness = subagent.harness || parentHarness
  const name = harness && harnessName(harness)
  const failed = subagent.stopReason === "error"
  return (
    <div data-slot="subagent-card" data-state={pending ? "requires_action" : subagent.state} className="border-s-2 border-(--edge) ps-(--s5)">
      <div className="flex min-h-(--row-list) items-center gap-(--s5)">
        <div className="min-w-0 flex-1">
          <p className="truncate text-(length:--t-body) font-semibold text-(--text)">{title}</p>
          {running && !subagent.thread.needs_you ? !pending && <Working label={[name, subagent.lastTool ? `now: ${subagent.lastTool}` : "working"].filter(Boolean).join(" · ")} since={subagent.startedTs} /> : (
            <p className="truncate text-(length:--t-meta) text-(--text2) tabular-nums">
              {[name, subagent.thread.needs_you ? "needs you" : failed ? "failed" : subagent.stopReason === "cancelled" ? "stopped" : "done", subagentStats(subagent)].filter(Boolean).join(" · ")}
            </p>
          )}
        </div>
        {onOpen && <button type="button" aria-label={`Open ${title}`} className={cn(word, "shrink-0 self-center")} onClick={onOpen}>Open</button>}
        {running && onStop && subagent.cancellable && <button type="button" aria-label={`Stop ${title}`} className={cn(quiet, "shrink-0")} onClick={onStop}>Stop</button>}
      </div>
      {pending && <div className="py-(--s3)">{renderPermission(pending)}</div>}
    </div>
  )
}
