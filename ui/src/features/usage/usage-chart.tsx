import { useRef } from "react"
import { harnessName } from "@/lib/format"
import { bucketLabel, fmt, type Series, type Window } from "./model"

// Identity colours are for per-agent series only; an agent without one is ink.
export const identity = (harness: string) => `var(--id-${harness === "agent" ? "cursor" : harness}, var(--text))`

// Stacked, not small multiples: it answers "how much" and "by whom" on one scale; the rows' swatches are its legend.
// Scrubbing it is read by the number above and the rows below, so the chart has no readout of its own.
export function UsageChart({ win, totals, series, shown, onShow }: { win: Window; totals: number[]; series: Series[]; shown: number | null; onShow: (bucket: number | null) => void }) {
  // A second tap on the same bar clears it. Only blur forgets: touch fires pointerleave before every click.
  const pinned = useRef<number | null>(null)
  const most = Math.max(...totals, 1)
  // Hours and month days have too many bars for a name under each.
  const every = Math.ceil(totals.length / 8)
  const say = (i: number) => [
    `${bucketLabel(win, i, true)}: ${fmt(totals[i]!)} tokens`,
    ...series.filter((s) => s.values[i]).map((s) => `${harnessName(s.key)} ${fmt(s.values[i]!)}`),
  ].join(" · ")
  return (
    <figure className="mt-(--s6)">
      <div role="group" aria-label="Output tokens by CLI over the period" className="draw-y flex h-[120px] items-stretch gap-(--s2)" onPointerLeave={() => onShow(null)}>
        {totals.map((total, i) => (
          <button key={i} type="button" aria-label={say(i)}
            onPointerEnter={() => onShow(i)} onFocus={() => onShow(i)} onBlur={() => { pinned.current = null; onShow(null) }}
            onClick={() => { pinned.current = pinned.current === i ? null : i; onShow(pinned.current) }}
            className={`flex min-w-0 flex-1 flex-col-reverse outline-none focus-visible:outline-2 focus-visible:outline-(--ring) ${shown !== null && shown !== i ? "opacity-35" : ""}`}>
            {total ? series.map((s) => <span key={s.key} className="block w-full shrink-0" style={{ height: `${(s.values[i]! / most) * 100}%`, background: identity(s.key) }} />)
              : <span className="block h-0.5 w-full bg-(--press)" />}
          </button>
        ))}
      </div>
      <div aria-hidden className="mt-(--s2) flex gap-(--s2) text-(length:--t-meta) text-(--text2)">
        {totals.map((_, i) => <span key={i} className="min-w-0 flex-1 overflow-visible whitespace-nowrap">{i % every ? "" : bucketLabel(win, i)}</span>)}
      </div>
    </figure>
  )
}
