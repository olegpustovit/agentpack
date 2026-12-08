import type { RefObject } from "react"
import { Banner, RowSkeleton } from "@/components/kit/feedback"
import { Button } from "@/components/ui/button"
import { useNavigate } from "@tanstack/react-router"
import { contextActions } from "@/components/kit/context-actions"
import type { TerminalSession, TerminalSnapshot } from "./terminal-session"

export function TerminalScreen({ stageRef, snapshot, terminal }: { stageRef: RefObject<HTMLDivElement | null>; snapshot: TerminalSnapshot; terminal: TerminalSession }) {
  const navigate = useNavigate()
  return (
    <div className="relative min-h-0 flex-1" {...contextActions(() => [
      { label: "Copy", run: () => terminal.copy() },
      { label: "Paste", run: () => terminal.paste() },
      { label: "Select All", group: 1, run: () => terminal.selectAll() },
      { label: "Clear Selection", group: 1, run: () => terminal.clearSelection() },
      { label: "Terminal accessibility", group: 2, run: () => void navigate({ to: "/settings/$pane", params: { pane: "general" } }) },
    ])}>
        <div ref={stageRef} aria-busy={snapshot.busy} className="absolute top-(--s2) right-0 bottom-0 left-(--s3) overflow-auto" />
        {snapshot.loading && (
          <div role="status" aria-label="Loading terminal" data-slot="terminal-loading" className="pointer-events-none absolute inset-0 p-(--s3)">
            <RowSkeleton className="w-3/4" />
          </div>
        )}
        {snapshot.error && <Banner tone="danger" className="absolute inset-x-0 top-0 bg-(--chrome)" action={<Button size="sm" onClick={() => terminal.reconnect()}>Retry</Button>}>{snapshot.error}</Banner>}
    </div>
  )
}
