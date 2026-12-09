import { Meter } from "@/components/kit/data"
import { limitNote } from "@/features/limits/limits-view"
import { remainingPercent, type AgentLimit } from "@/features/limits/model"
import type { LimitWindow } from "@/lib/api-types"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { identity } from "./usage-chart"

// One set of columns for every window of every CLI: name, number, bar, which window and when it returns.
// A phone puts the bar on its own line under the number.
const line = "grid grid-cols-[9rem_6.5rem_minmax(0,1fr)_14rem] items-center gap-x-(--s5) max-[760px]:grid-cols-[minmax(0,1fr)_auto] max-[760px]:gap-y-(--s2)"
const barCell = "max-[760px]:order-last max-[760px]:col-span-2"

export function LimitsLedger({ rows, signedOut, now }: { rows: AgentLimit[]; signedOut: string[]; now: number }) {
  return (
    <ul aria-label="Limits" className="mt-(--s4)">
      {rows.map((row) => {
        const out = signedOut.includes(row.provider) || !row.window
        return (
          <li key={row.provider} data-provider={row.provider} className="py-(--s3) max-[760px]:py-(--s5)">
            {out ? (
              <div className={cn(line, "min-h-(--ctl)")}>
                <Name id={row.provider} />
                <span className="text-(length:--t-body) text-(--text2) max-[760px]:text-end">signed out</span>
              </div>
            ) : row.windows.map((window, i) => <Window key={window.id} provider={row.provider} window={window} first={i === 0} observed={row.observed} now={now} />)}
          </li>
        )
      })}
    </ul>
  )
}

function Name({ id }: { id: string }) {
  return (
    <span className="flex min-w-0 items-center gap-(--s4) text-(length:--t-body) font-bold">
      <span aria-hidden className="size-2.5 shrink-0" style={{ background: identity(id) }} />
      <span className="truncate">{harnessName(id)}</span>
    </span>
  )
}

function Window({ provider, window, first, observed, now }: { provider: string; window: LimitWindow; first: boolean; observed: number; now: number }) {
  const left = remainingPercent(window)!
  const { reset, pace } = limitNote(window, observed, now)
  const percent = `${Math.round(left)}%${first ? " left" : ""}`
  return (
    <div data-window={window.id} data-context-copy className={cn(line, "tabular-nums", first ? "min-h-(--ctl)" : "min-h-5 text-(length:--t-meta) text-(--text2) max-[760px]:mt-(--s4)")}>
      {first ? <Name id={provider} /> : <span className="max-[760px]:hidden" />}
      {/* A phone has no name column, so a further window is named beside its number. */}
      {!first && <span className="hidden max-[760px]:block">{window.label}{reset && ` · ${reset}`}</span>}
      <span className={cn("whitespace-nowrap max-[760px]:text-end", first && "text-(length:--t-head) font-bold tracking-[-0.015em]", left <= 5 && "text-(--danger)")}>{percent}</span>
      <span className={cn(barCell, !first && "[&>meter]:h-[3px] [&>meter::-webkit-meter-bar]:h-[3px]")}>
        <Meter label={`${harnessName(provider)} ${window.label}: ${Math.round(left)}% left`} value={left} color={identity(provider)} />
      </span>
      <span className={cn("min-w-0 text-(length:--t-meta) max-[760px]:col-span-2", !first && "max-[760px]:hidden")}>
        <span className="text-(--text)">{window.label}</span>
        {reset && <span className="text-(--text2)"> · {reset}</span>}
      </span>
      {/* Its own grid row, so the line above stays level with the bar. */}
      {pace && <span className="col-start-4 text-(length:--t-meta) font-bold whitespace-nowrap text-(--text) max-[760px]:col-span-2 max-[760px]:col-start-1">{pace}</span>}
    </div>
  )
}
