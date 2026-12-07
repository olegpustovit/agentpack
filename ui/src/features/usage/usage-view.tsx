import { useNavigate } from "@tanstack/react-router"
import { LimitsSection } from "@/features/limits/limits-view"
import { useMachines } from "@/features/machines/queries"
import { Chapter } from "@/features/system/system-page"
import { Word } from "@/features/system/row"
import { routeMissing } from "@/lib/api"
import { bucketize, fmt, metrics, rangeName, totalsBy, type Range } from "./model"
import { UsageChart } from "./usage-chart"
import { useUsage } from "./use-usage"

const next: Record<Range, Range> = { week: "month", month: "day", day: "week" }

// Am I about to run out, and what did I burn: what is left, one total, one chart, three projects.
export function UsageSection({ quiet }: { quiet: boolean }) {
  const { range, win, query, rows } = useUsage()
  const navigate = useNavigate()
  const machines = useMachines()
  const { totals } = bucketize(rows, win, "out", () => "")
  const total = totals.reduce((sum, value) => sum + value, 0)
  const projects = [...totalsBy(rows, "out", (row) => row.folder_id)].filter(([id, value]) => value > 0 && id && id !== "Unknown folder").sort((a, b) => b[1] - a[1]).slice(0, 3)
  const offline = machines.filter((machine) => !machine.online).map((machine) => machine.name)
  const period = rangeName(win)
  return (
    <Chapter id="usage" title="Usage">
      <LimitsSection quiet={quiet} />
      {routeMissing(query.error) ? (
        <p className="mt-(--s4) text-[18px]">This gateway needs an update to show usage.</p>
      ) : query.error ? (
        <p className="mt-(--s4) flex items-center gap-(--s4) text-[18px]">Couldn't load usage. <Word onClick={() => void query.refetch()}>Retry</Word></p>
      ) : query.data && (
        <>
          <div className="mt-14 flex flex-wrap items-baseline gap-x-(--s3)">
            <span className="text-(length:--t-hero) leading-none font-[650] tracking-[-0.035em] tabular-nums">{total ? fmt(total, metrics.out.kind) : "No"}</span>
            <span className="text-[18px]">output tokens</span>
            <Word aria-label={`Range: ${period}. Show ${next[range]}`} className="font-semibold underline decoration-2 underline-offset-4"
              onClick={() => void navigate({ to: "/system", search: (prev) => ({ ...prev, range: next[range] === "week" ? undefined : next[range] }), hash: "usage", replace: true })}>
              {period.toLowerCase()}
            </Word>
          </div>
          {total > 0 && <UsageChart key={win.range} win={win} totals={totals} />}
          {projects.length > 0 && (
            <ul aria-label="Top projects" className="mt-(--s3)">
              {projects.map(([id, value]) => (
                <li key={id} className="flex min-h-11 items-center gap-(--s4) text-[18px]">
                  <span className="min-w-0 flex-1 truncate">{id || "No folder"}</span>
                  <span className="tabular-nums text-(--text2)">{fmt(value, metrics.out.kind)}</span>
                </li>
              ))}
            </ul>
          )}
          {offline.length > 0 && <p className="mt-(--s2) text-(length:--t-meta) text-(--text2)">May be missing recent turns from {offline.join(", ")}.</p>}
        </>
      )}
    </Chapter>
  )
}
