import { useState } from "react"
import { harnessName } from "@/lib/format"
import { bucketLabel, fmt, type Series, type Window } from "./model"

// Identity colours are for per-agent series only; an agent without one is ink.
export const identity = (harness: string) => `var(--id-${harness === "agent" ? "cursor" : harness}, var(--text))`

// Stacked, not small multiples: it answers "how much" and "by whom" on one scale; each agent's own shape is in its row.
export function UsageChart({ win, totals, series }: { win: Window; totals: number[]; series: Series[] }) {
  const [shown, setShown] = useState<number | null>(null)
  const most = Math.max(...totals, 1)
  // Hours and month days have too many bars for a name under each.
  const every = Math.ceil(totals.length / 8)
  const say = (i: number) => [
    `${bucketLabel(win, i, true)}: ${fmt(totals[i]!)} tokens`,
    ...series.filter((s) => s.values[i]).map((s) => `${harnessName(s.key)} ${fmt(s.values[i]!)}`),
  ].join(" · ")
  return (
    <figure className="mt-(--s6)">
      <div role="group" aria-label="Output tokens by agent over the period" className="flex h-[120px] items-stretch gap-(--s2)" onPointerLeave={() => setShown(null)}>
        {totals.map((total, i) => (
          <button key={i} type="button" aria-label={say(i)}
            onPointerEnter={() => setShown(i)} onFocus={() => setShown(i)} onBlur={() => setShown(null)} onClick={() => setShown(i)}
            className="flex min-w-0 flex-1 flex-col-reverse outline-none focus-visible:outline-2 focus-visible:outline-(--ring)">
            {total ? series.map((s) => <span key={s.key} className="block w-full shrink-0" style={{ height: `${(s.values[i]! / most) * 100}%`, background: identity(s.key) }} />)
              : <span className="block h-0.5 w-full bg-(--press)" />}
          </button>
        ))}
      </div>
      <div aria-hidden className="mt-(--s2) flex gap-(--s2) text-(length:--t-meta) text-(--text2)">
        {totals.map((_, i) => <span key={i} className="min-w-0 flex-1 overflow-visible whitespace-nowrap">{i % every ? "" : bucketLabel(win, i)}</span>)}
      </div>
      <figcaption aria-live="polite" className="min-h-5 text-(length:--t-meta) tabular-nums">{shown === null ? "" : say(shown)}</figcaption>
    </figure>
  )
}

// The row's own series; its numbers are beside it, so it is decoration to a screen reader.
export function Spark({ values, most, color }: { values: number[]; most: number; color: string }) {
  return (
    <span aria-hidden className="flex h-6 items-end gap-px">
      {values.map((value, i) => <span key={i} className="min-w-0 flex-1" style={{ height: value ? `${Math.max(6, (value / most) * 100)}%` : 1, background: value ? color : "var(--press)" }} />)}
    </span>
  )
}
