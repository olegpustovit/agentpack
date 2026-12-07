import { Link, useNavigate } from "@tanstack/react-router"
import { LOW, limitNote, useAgentLimits } from "@/features/limits/limits-view"
import type { AgentLimit } from "@/features/limits/model"
import { useMachines } from "@/features/machines/queries"
import { Chapter } from "@/features/system/system-page"
import { Word } from "@/features/system/row"
import { routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { bucketize, fmt, rangeName, reportsCost, totalsBy, type Range, type UsageHour } from "./model"
import { identity, Spark, UsageChart } from "./usage-chart"
import { useUsage } from "./use-usage"

const next: Record<Range, Range> = { week: "month", month: "day", day: "week" }
const columns = "grid grid-cols-[7rem_minmax(0,1fr)_7rem_13rem] items-center gap-x-(--s6) max-[760px]:grid-cols-[minmax(0,1fr)_auto] max-[760px]:gap-y-(--s2)"

// Am I about to run out, and where did it go: one total, its shape by agent, each agent, three projects.
export function UsageSection({ quiet }: { quiet: boolean }) {
  const { range, win, query, rows } = useUsage()
  const { rows: limits, now } = useAgentLimits()
  const navigate = useNavigate()
  const machines = useMachines()
  const { totals, series } = bucketize(rows, win, "out", (row) => row.harness)
  const total = totals.reduce((sum, value) => sum + value, 0)
  const projects = [...totalsBy(rows, "out", (row) => row.folder_id)].filter(([id, value]) => value > 0 && id && id !== "Unknown folder").sort((a, b) => b[1] - a[1]).slice(0, 3)
  const offline = machines.filter((machine) => !machine.online).map((machine) => machine.name)
  const period = rangeName(win).toLowerCase()
  const tightest = limits.filter((row) => row.left !== undefined).sort((a, b) => a.left! - b.left!)[0]
  // Most used first, as the chart stacks them; an agent with a limit but no use this period keeps a row.
  const agents = [...series.map((s) => s.key), ...limits.map((row) => row.provider).filter((id) => !series.some((s) => s.key === id))]
  // One scale for every row, so a small agent looks small.
  const most = Math.max(1, ...series.flatMap((s) => s.values))
  return (
    <Chapter id="usage" title="Usage">
      {routeMissing(query.error) ? (
        <p className="mt-(--s6) text-(length:--t-body)">This gateway needs an update to show usage.</p>
      ) : query.error ? (
        <p className="mt-(--s6) flex items-center gap-(--s6) text-(length:--t-body)">Couldn't load usage. <Word onClick={() => void query.refetch()}>Retry</Word></p>
      ) : null}
      {query.data && (
        <div className="mt-(--s6) flex flex-wrap items-baseline gap-x-(--s4)">
          <span className="text-(length:--t-number) leading-none font-bold tracking-[-0.03em] tabular-nums">{total ? fmt(total) : "No"}</span>
          <span className="text-(length:--t-body)">output tokens</span>
          <Word aria-label={`Range: ${period}. Show ${next[range]}`} className="text-(length:--t-body) font-semibold underline decoration-2 underline-offset-4"
            onClick={() => void navigate({ to: "/system", search: (prev) => ({ ...prev, range: next[range] === "week" ? undefined : next[range] }), hash: "usage", replace: true })}>
            {period}
          </Word>
          {cost(rows) && <span className="ms-auto text-(length:--t-meta) text-(--text2) tabular-nums">{cost(rows)}</span>}
        </div>
      )}
      {tightest && (
        <p className={cn("mt-(--s4) text-(length:--t-body)", !quiet && tightest.left! < LOW && "bg-(--signal) px-(--s5) py-(--s4) text-(--on-signal)")}>
          <span className="font-semibold">{`Tightest limit: ${harnessName(tightest.provider)}, ${Math.round(tightest.left!)}% left`}</span>
          {limitNote(tightest, now) && ` · ${limitNote(tightest, now)}`}
        </p>
      )}
      {total > 0 && <UsageChart key={win.range} win={win} totals={totals} series={series} />}
      {agents.length > 0 && (
        <ul aria-label="Agents" className="mt-(--s6)">
          {agents.map((id) => {
            const own = series.find((s) => s.key === id)
            const limit = limits.find((row) => row.provider === id)
            return (
              <li key={id} data-provider={id} className={cn(columns, "min-h-(--row-h-2) py-(--s2) text-(length:--t-body) max-[760px]:py-(--s5)")}>
                <span className="truncate font-semibold">{harnessName(id)}</span>
                <span className="max-[760px]:order-last max-[760px]:col-span-2">{own && <Spark values={own.values} most={most} color={identity(id)} />}</span>
                <span className="text-end tabular-nums">
                  {own && <>{fmt(own.total)} <span className="text-(length:--t-meta) text-(--text2)">{`${Math.round((own.total / total) * 100)}%`}</span></>}
                </span>
                <Left limit={limit} now={now} />
              </li>
            )
          })}
        </ul>
      )}
      {projects.length > 0 && (
        <>
          <h3 className="mt-(--s8) text-(length:--t-meta) text-(--text2)">Top projects</h3>
          <ul aria-label="Top projects">
            {projects.map(([id, value]) => (
              <li key={id} className={cn(columns, "min-h-(--row-h) text-(length:--t-body)")}>
                <span className="col-span-2 truncate max-[760px]:col-span-1">{id}</span>
                <span className="text-end tabular-nums">{fmt(value)} <span className="text-(length:--t-meta) text-(--text2)">{`${Math.round((value / total) * 100)}%`}</span></span>
              </li>
            ))}
          </ul>
        </>
      )}
      {offline.length > 0 && <p className="mt-(--s4) text-(length:--t-meta) text-(--text2)">May be missing recent turns from {offline.join(", ")}.</p>}
    </Chapter>
  )
}

// Only agents that report cost count, so the line names them.
function cost(rows: UsageHour[]): string {
  const paid = rows.filter((row) => row.cost_micros > 0)
  if (!reportsCost(paid)) return ""
  const names = [...new Set(paid.map((row) => harnessName(row.harness)))].sort()
  return `${fmt(paid.reduce((sum, row) => sum + row.cost_micros, 0) / 1e6, "cost")} reported by ${new Intl.ListFormat("en").format(names)}`
}

function Left({ limit, now }: { limit?: AgentLimit; now: number }) {
  if (!limit) return <span />
  if (limit.left === undefined)
    return <Link to="/system" hash="vault" className="justify-self-end font-semibold underline decoration-2 underline-offset-4">Sign in</Link>
  return (
    <span className="text-end max-[760px]:col-span-2 max-[760px]:text-start">
      <span className={cn("block tabular-nums max-[760px]:inline max-[760px]:me-(--s4)", limit.left < LOW && "font-semibold")}>{`${Math.round(limit.left)}% left`}</span>
      <span className="block text-(length:--t-meta) text-(--text2) max-[760px]:inline">{[limit.window?.label, limitNote(limit, now).split(" · ").pop()].filter(Boolean).join(" · ")}</span>
    </span>
  )
}
