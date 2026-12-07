import { useEffect, useState } from "react"
import { Button } from "@/components/ui/button"
import { dismissActivity, useActivity } from "@/lib/hud"
import { cn } from "@/lib/utils"

const FRESH_MS = 4000

// One line of words, only while there is something to say: an outcome for four seconds
// (with Undo when offered), a failure until it is handled. Nothing floats over content.
export function ActivityViewer() {
  const latest = useActivity()[0]
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!latest || latest.tone === "failed") return
    setNow(Date.now())
    const timer = setTimeout(() => setNow(Date.now()), FRESH_MS + 50)
    return () => clearTimeout(timer)
  }, [latest])
  const failed = latest?.tone === "failed"
  if (!latest || (!failed && now - latest.at >= FRESH_MS)) return null

  return (
    <div data-slot="activity" key={latest.id} className="activity-in flex shrink-0 flex-wrap items-center gap-x-(--s4) px-(--margin) text-(length:--t-meta)">
      <span aria-live="polite" className={cn("min-w-0 py-(--s2)", failed && "font-semibold text-(--danger)")}>{latest.message}</span>
      {!failed && latest.undo && <Button variant="ghost" size="sm" onClick={() => { dismissActivity(latest.id); latest.undo?.() }}>Undo</Button>}
      {failed && latest.retry && <Button variant="ghost" size="sm" onClick={() => { dismissActivity(latest.id); latest.retry?.() }}>Retry</Button>}
      {failed && <Button variant="ghost" size="sm" className="text-(--text2)" onClick={() => dismissActivity(latest.id)}>Dismiss</Button>}
    </div>
  )
}
