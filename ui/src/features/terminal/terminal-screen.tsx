import type { RefObject } from "react"
import { Banner, RowSkeleton } from "@/components/kit/feedback"
import { Button } from "@/components/ui/button"
import { Link } from "@tanstack/react-router"
import { RowContextMenu, RowContextMenuContent, RowContextMenuItem, RowContextMenuTrigger } from "@/components/kit/overlays"
import { ContextMenuSeparator } from "@/components/ui/context-menu"
import type { TerminalSession, TerminalSnapshot } from "./terminal-session"

export function TerminalLoading() {
  return <div role="status" aria-label="Loading terminal" data-slot="terminal-loading" className="pointer-events-none absolute inset-0 p-(--s3)">
    <RowSkeleton className="w-3/4" />
  </div>
}

export function TerminalScreen({ stageRef, snapshot, terminal }: { stageRef: RefObject<HTMLDivElement | null>; snapshot: TerminalSnapshot; terminal: TerminalSession }) {
  return (
    <RowContextMenu>
      <RowContextMenuTrigger className="relative min-h-0 flex-1">
        <div ref={stageRef} aria-busy={snapshot.busy} className="absolute top-(--s2) right-0 bottom-0 left-(--s3) overflow-auto" />
        {snapshot.loading && <TerminalLoading />}
        {snapshot.error && <Banner tone="danger" className="absolute inset-x-0 top-0 bg-(--chrome)" action={<Button size="sm" onClick={() => terminal.reconnect()}>Retry</Button>}>{snapshot.error}</Banner>}
      </RowContextMenuTrigger>
      <RowContextMenuContent>
        <RowContextMenuItem onClick={() => terminal.copy()}>Copy</RowContextMenuItem>
        <RowContextMenuItem onClick={() => terminal.paste()}>Paste</RowContextMenuItem>
        <ContextMenuSeparator />
        <RowContextMenuItem onClick={() => terminal.selectAll()}>Select All</RowContextMenuItem>
        <RowContextMenuItem onClick={() => terminal.clearSelection()}>Clear Selection</RowContextMenuItem>
        <ContextMenuSeparator />
        <RowContextMenuItem render={<Link to="/settings/$pane" params={{ pane: "general" }} />}>Terminal accessibility</RowContextMenuItem>
      </RowContextMenuContent>
    </RowContextMenu>
  )
}
