import { useState } from "react"
import { cn } from "@/lib/utils"
import { bucketLabel, fmt, type Window } from "./model"

// Ink bars, no axis, no grid: the shape of the period. Pointing at or tabbing to a bar writes its value.
export function UsageChart({ win, totals }: { win: Window; totals: number[] }) {
  const [shown, setShown] = useState<number | null>(null)
  const most = Math.max(...totals, 1)
  // Hours and month days have too many bars for a name under each.
  const every = Math.ceil(totals.length / 8)
  return (
    <figure className="mt-(--s4)">
      <div role="group" aria-label="Output tokens over the period" className="flex h-52 items-stretch gap-1" onPointerLeave={() => setShown(null)}>
        {totals.map((total, i) => (
          <button key={i} type="button" aria-label={`${bucketLabel(win, i, true)}: ${fmt(total, "tokens")} tokens`}
            onPointerEnter={() => setShown(i)} onFocus={() => setShown(i)} onBlur={() => setShown(null)} onClick={() => setShown(i)}
            className="group flex min-w-0 flex-1 flex-col justify-end outline-none focus-visible:outline-2 focus-visible:outline-(--ring)">
            <span className={cn("block w-full bg-(--text) group-hover:opacity-70", !total && "bg-(--press)")} style={{ height: total ? `${Math.max(3, (total / most) * 100)}%` : 2 }} />
          </button>
        ))}
      </div>
      <div aria-hidden className="mt-(--s2) flex gap-1 text-(length:--t-meta) text-(--text2)">
        {totals.map((_, i) => <span key={i} className="min-w-0 flex-1 overflow-visible whitespace-nowrap">{i % every ? "" : bucketLabel(win, i)}</span>)}
      </div>
      <figcaption aria-live="polite" className="min-h-5 text-(length:--t-meta) tabular-nums">
        {shown === null ? "" : `${bucketLabel(win, shown, true)} · ${fmt(totals[shown]!, "tokens")}`}
      </figcaption>
    </figure>
  )
}
