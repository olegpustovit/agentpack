import { useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { LoadError, RowSkeleton } from "@/components/kit/feedback"
import { useState, type ReactNode } from "react"
import { useAgentLimits } from "@/features/limits/limits-view"
import { cliRank } from "@/features/limits/model"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { sharedSignInsQuery } from "@/features/settings/vault-model"
import { Chapter } from "@/features/system/system-page"
import { Word } from "@/features/system/row"
import { routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { LimitsLedger } from "./limits-ledger"
import { bucketLabel, bucketize, fmt, rangeName, reportsCost, totalsBy, type Range, type UsageHour } from "./model"
import { identity, UsageChart } from "./usage-chart"
import { useUsage } from "./use-usage"

const next: Record<Range, Range> = { week: "month", month: "day", day: "week" }
const columns = "grid grid-cols-[minmax(0,1fr)_6rem_4rem_6rem] items-center gap-x-(--s5) max-[760px]:grid-cols-[minmax(0,1fr)_4.5rem_3rem_4rem] max-[760px]:gap-x-(--s3)"

// Am I about to run out, then where did it go: every limit window first, then one total, its shape, each CLI, three projects.
export function UsageSection({ notice }: { notice?: ReactNode }) {
  const expired = (useQuery(sharedSignInsQuery).data ?? []).filter((row) => row.state === "expired").map((row) => row.harness)
  const { range, win, query, rows } = useUsage()
  const { rows: limits, now, loading: limitsLoading, error: limitsError, retry: retryLimits } = useAgentLimits()
  const navigate = useNavigate()
  const machines = useMachines()
  const local = useQuery(identityQuery).data?.node
  const reporting = query.data?.coverage?.filter((entry) => entry.state === "pending") ?? []
  const { totals, series } = bucketize(rows, win, "out", (row) => row.harness)
  series.sort((a, b) => cliRank(a.key) - cliRank(b.key))
  const total = totals.reduce((sum, value) => sum + value, 0)
  const projects = [...totalsBy(rows, "out", (row) => row.folder_id)].filter(([id, value]) => value > 0 && id && id !== "Unknown folder").sort((a, b) => b[1] - a[1]).slice(0, 3)
  const offline = machines.filter((machine) => !machine.online).map((machine) => machine.name)
  const period = rangeName(win).toLowerCase()
  // The scrubbed bar; the number and the rows read it instead of the whole range.
  const [scrub, setScrub] = useState<{ range: Range; bucket: number } | null>(null)
  const shown = scrub?.range === range ? scrub.bucket : null
  const value = (s: (typeof series)[number]) => (shown === null ? s.total : s.values[shown]!)
  const shownTotal = shown === null ? total : totals[shown]!
  return (
    <Chapter id="usage" title="Usage">
      {notice}
      {routeMissing(query.error) ? (
        <p className="mt-(--s6) text-(length:--t-body)">This gateway needs an update to show usage.</p>
      ) : query.error ? (
        <LoadError what="usage" error={query.error} retry={() => void query.refetch()} />
      ) : null}
      {limitsError && <LoadError what="limits" error={limitsError} retry={retryLimits} />}
      {limitsLoading && !limitsError && <RowSkeleton />}
      {limits.length > 0 && (
        <>
          <h2 className="section-title mt-(--s7)">Limits</h2>
          <LimitsLedger rows={limits} signedOut={expired} now={now} />
        </>
      )}
      <h2 className="section-title mt-(--s8)">Tokens</h2>
      <div className="mt-(--s4) flex flex-wrap items-baseline gap-x-(--s4)">
        {query.isPending && <RowSkeleton className="w-24" />}
        {query.data && <>
          <span className="text-(length:--t-number) leading-none font-bold tracking-[-0.03em] tabular-nums">{shownTotal ? fmt(shownTotal) : "No"}</span>
          <span className="text-(length:--t-body)">output tokens</span>
        </>}
        {shown === null && <Word aria-label={`Range: ${period}. Show ${next[range]}`} className="text-(length:--t-body) underline decoration-2 underline-offset-4"
          onClick={() => void navigate({ to: "/system", search: (prev) => ({ ...prev, range: next[range] === "week" ? undefined : next[range] }), hash: "usage", replace: true })}>
          {period}
        </Word>}
        <span aria-live="polite" className="text-(length:--t-meta) text-(--text2) tabular-nums">{shown === null ? cost(rows) : bucketLabel(win, shown, true)}</span>
      </div>
      {total > 0 && <UsageChart key={win.range} win={win} totals={totals} series={series} shown={shown} onShow={(bucket) => setScrub(bucket === null ? null : { range, bucket })} />}
      {series.length > 0 && (
        <ul aria-label="CLIs" className="mt-(--s5)">
          {series.map((own) => {
            const paid = rows.filter((row) => row.harness === own.key && row.cost_micros > 0).reduce((sum, row) => sum + row.cost_micros, 0)
            return (
              <li key={own.key} data-context-copy className={cn(columns, "min-h-(--row-h) text-(length:--t-body) tabular-nums")}>
                <span className="flex min-w-0 items-center gap-(--s4)">
                  <span aria-hidden className="size-2.5 shrink-0" style={{ background: identity(own.key) }} />
                  <span className="truncate">{harnessName(own.key)}</span>
                </span>
                <span className="text-end">{fmt(value(own))}</span>
                <span className="text-end text-(length:--t-meta) text-(--text2)">{shownTotal ? `${Math.round((value(own) / shownTotal) * 100)}%` : ""}</span>
                <span className="text-end text-(length:--t-meta) text-(--text2)">{paid > 0 && shown === null ? fmt(paid / 1e6, "cost") : ""}</span>
              </li>
            )
          })}
        </ul>
      )}
      {projects.length > 0 && (
        <>
          <h3 className="section-title mt-(--s8)">Top projects</h3>
          <ul aria-label="Top projects">
            {projects.map(([id, value]) => (
              <li key={id} data-context-copy className={cn(columns, "min-h-(--row-h) text-(length:--t-body)")}>
                <span className="truncate">{id}</span>
                <span className="text-end tabular-nums">{fmt(value)}</span>
                <span className="text-end text-(length:--t-meta) text-(--text2) tabular-nums">{`${Math.round((value / total) * 100)}%`}</span>
              </li>
            ))}
          </ul>
        </>
      )}
      {reporting.length > 0 && <ul aria-label="Machine usage" className="mt-(--s6)">
        {reporting.map(({ node_id }) => <li key={node_id} aria-busy="true" className="flex min-h-(--row-h-2) items-center gap-(--s4)">
          <span>{node_id === local?.id ? local.name : machines.find((machine) => machine.id === node_id)?.name ?? node_id}</span>
          <RowSkeleton className="w-48" />
        </li>)}
      </ul>}
      {offline.length > 0 && <p className="mt-(--s4) text-(length:--t-meta) text-(--text2)">May be missing recent turns from {offline.join(", ")}.</p>}
    </Chapter>
  )
}

// Only agents that report cost count, and their rows show it.
function cost(rows: UsageHour[]): string {
  const paid = rows.filter((row) => row.cost_micros > 0)
  if (!reportsCost(paid)) return ""
  return `${fmt(paid.reduce((sum, row) => sum + row.cost_micros, 0) / 1e6, "cost")} reported`
}
