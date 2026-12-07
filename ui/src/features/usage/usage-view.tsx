import { lazy, Suspense, useRef, useState, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { getRouteApi, useNavigate } from "@tanstack/react-router"
import { ChevronLeft, ChevronRight, Folder } from "lucide-react"
import { Section } from "@/components/kit/data"
import { Banner, Empty, RowSkeleton } from "@/components/kit/feedback"
import { FilterButton, FilterToken } from "@/components/kit/filters"
import { PopupSelect } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { Button } from "@/components/ui/button"
import { AgentTile } from "@/components/kit/agent-tile"
import { useEventsConnected } from "@/features/events/use-events"
import { LimitsSection } from "@/features/limits/limits-view"
import { topologyQuery, useMachines } from "@/features/machines/queries"
import { ToolbarSlot, ToolbarTitle } from "@/features/shell/toolbar-slot"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { routeMissing } from "@/lib/api"
import { plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  activeIn,
  averageOf,
  bucketEnd,
  bucketLabel,
  bucketOf,
  bucketize,
  changeOf,
  comparisonWindowLabel,
  costCoverage,
  exactRangeLabel,
  fmt,
  inView,
  metrics,
  rangeName,
  reportsCost,
  totalsBy,
  usageDataState,
  type Kind,
  type Metric,
  type Range,
  type UsageHour,
  type View,
} from "./model"
import { UsageChart } from "./usage-chart"
import { seriesColor, useNames, useUsage, type Names } from "./use-usage"

// Loaded on first open, so Popover stays out of the route bundle.
const UsageFilters = lazy(() => import("./usage-filters"))
const usageRoute = getRouteApi("/_app/usage")

type Dimension = "project" | "agent"
const dimensions: Dimension[] = ["project", "agent"]
const filterDimensions = ["project", "machine", "agent"] as const
const filterLabels = { project: "Project", machine: "Machine", agent: "Agent" }

const dimensionKey: Record<Dimension, (row: UsageHour) => string> = {
  project: (row) => row.folder_id,
  agent: (row) => row.harness,
}
const dimensionTitle: Record<Dimension, string> = { project: "Projects", agent: "Agents" }

const rangeItems: { value: Range; label: string }[] = [
  { value: "day", label: "Day" },
  { value: "week", label: "Week" },
  { value: "month", label: "Month" },
]

const metricItems: { value: Metric; label: string }[] = (Object.entries(metrics) as [Metric, (typeof metrics)[Metric]][]).map(([value, entry]) => ({
  value,
  label: entry.label,
}))

export function UsageView() {
  const { project, machine, agent } = usageRoute.useSearch()
  const view: View = { project, machine, agent }
  const [filtersOpen, setFiltersOpen] = useState(false)
  const [filtersLoaded, setFiltersLoaded] = useState(false)
  const filterButton = useRef<HTMLButtonElement>(null)
  const isPhone = useIsPhone()
  const live = useEventsConnected()
  const machines = useMachines()
  const usage = useUsage()
  const { metric, win, previous, query, now } = usage
  const names = useNames()
  const coverage = query.data?.coverage
  const topology = useQuery({ ...topologyQuery(live), enabled: query.isSuccess && !coverage }).data
  const [hover, setHover] = useState<number | null>(null)
  // A pinned bar belongs to one window; another range or period starts unpinned.
  const windowKey = `${win.range}:${win.starts[0]}`
  const [pin, setPin] = useState<{ key: string; index: number } | null>(null)
  const pinned = pin?.key === windowKey ? pin.index : null
  const setPinned = (index: number | null) => setPin(index === null ? null : { key: windowKey, index })
  const { kind: unit, label } = metrics[metric]
  const navigate = useNavigate()

  const rows = usage.rows.filter((row) => inView(row, view))
  const previousRows = usage.previousRows.filter((row) => inView(row, view))
  const previousTotal = previousRows.reduce((sum, row) => sum + metrics[metric].value(row), 0)
  const byAgent = !view.agent
  const stack = byAgent ? dimensionKey.agent : (row: UsageHour) => row.model
  const { totals, series } = bucketize(rows, win, metric, stack)
  const average = averageOf(totals, win, now)
  const total = totals.reduce((sum, value) => sum + value, 0)
  const color = (key: string, index: number) => seriesColor(key, index, byAgent)
  const sessions = (query.data?.sessions ?? []).filter((session) => inView(session, view) && activeIn(session, win.starts[0]!, win.end))
  const active = filterDimensions.flatMap((key) => (view[key] === undefined ? [] : [{ key, value: names.of(key, view[key]) }]))
  const filtered = active.length > 0
  const title = active.length === 1 ? active[0]!.value : "Usage"
  const period = rangeName(win)
  const exactRange = exactRangeLabel(win)
  const compareWindow = comparisonWindowLabel(previous)
  const shown = hover ?? pinned
  const costBuckets = new Set(rows.filter((row) => row.cost_micros >= 0).map((row) => bucketOf(win, row.hour * 1000)))
  const valueLabel = (index: number | null) => metric === "cost" && (index === null ? !costBuckets.size : !costBuckets.has(index))
    ? "Not reported"
    : fmt(index === null ? total : totals[index]!, unit)

  const inScope = (id: string) => view.machine === undefined || names.machineId(view.machine) === names.machineId(id)
  const shortDate = (date: string) => new Date(date).toLocaleDateString(undefined, { month: "short", day: "numeric" })
  const incomplete = coverage
    ? coverage.filter((entry) => entry.state !== "current" && inScope(entry.node_id)).map((entry) => {
        const name = names.machine(entry.node_id)
        const status = entry.state === "offline" ? "offline" : entry.state === "stale" ? "sync delayed" : "waiting for first sync"
        return `${name} ${status}${entry.last_sync ? ` (last synced ${shortDate(entry.last_sync)})` : ""}`
      })
    : machines.filter((machine) => !machine.online && inScope(machine.id)).map((machine) => {
        const lastSeen = topology?.peers.find((peer) => peer.id === machine.id)?.last_seen
        return `${machine.name} offline${lastSeen ? ` since ${shortDate(lastSeen)}` : ""}`
      })
  const dataState = usageDataState({ pending: query.isPending, error: Boolean(query.error), hasData: rows.length > 0 || sessions.length > 0, incompleteCount: incomplete.length })

  const canReset = filtered || usage.range !== "week" || usage.back > 0 || metric !== "out" || pinned !== null
  const updateSearch = (patch: { range?: Range; back?: number; metric?: Metric }) =>
    void navigate({
      to: ".",
      search: (prev: Record<string, unknown>) => ({
        ...prev,
        ...(patch.range !== undefined ? { range: patch.range === "week" ? undefined : patch.range } : {}),
        ...(patch.back !== undefined ? { back: patch.back || undefined } : {}),
        ...(patch.metric !== undefined ? { metric: patch.metric === "out" ? undefined : patch.metric } : {}),
      }),
      replace: true,
    })

  const setFilter = (patch: View) =>
    void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, ...patch }), replace: true })
  const clearFilters = () => setFilter({ project: undefined, machine: undefined, agent: undefined })

  const resetAll = () => {
    setPinned(null)
    void navigate({ to: "/usage", search: {}, replace: true })
  }

  function openFilters(open: boolean) {
    if (open) setFiltersLoaded(true)
    setFiltersOpen(open)
  }

  const filterName = filtered ? `Filters, ${active.length} on` : "Filters"
  const filterTrigger = (
    <FilterButton ref={filterButton} active={filtered} aria-label={filterName} title={filterName} aria-expanded={filtersOpen} onClick={() => openFilters(!filtersOpen)} />
  )

  const emptyRange = rows.length === 0 && sessions.length === 0

  return (
    <div className="flex h-full min-h-0 flex-col">
      <ToolbarTitle title={title} subtitle={period} />
      {!isPhone && <RangeControls range={usage.range} back={usage.back} period={period}>{filterTrigger}</RangeControls>}
      {filtersLoaded && (
        <Suspense fallback={null}>
          <UsageFilters anchor={filterButton} open={filtersOpen} onOpenChange={openFilters} view={view} rows={usage.rows} metric={metric} names={names} onFilter={setFilter} />
        </Suspense>
      )}
      {filtered && (
        <div role="group" aria-label="Active filters" className="flex shrink-0 flex-wrap items-center gap-(--s2) border-b-[0.5px] border-(--sep) px-(--s6) py-(--s3) max-[760px]:px-(--s4)">
          {active.map(({ key, value }) => <FilterToken key={key} label={filterLabels[key]} value={value} onOpen={() => openFilters(true)} onRemove={() => setFilter({ [key]: undefined })} />)}
          <button type="button" onClick={clearFilters} className="ms-auto rounded-(--r-xs) text-(length:--fs-xs) font-medium text-(--accent) hover:underline">Clear</button>
        </div>
      )}
      {routeMissing(query.error) ? (
        <Banner tone="warn">This gateway needs an update to show usage.</Banner>
      ) : (
        query.error && (
          <Banner tone="danger" action={<Button type="button" size="sm" variant="ghost" onClick={() => void query.refetch()}>Retry</Button>}>
            {`Unavailable · Couldn't load usage: ${query.error.message}`}
          </Banner>
        )
      )}
      {dataState === "partial" && <Banner>{`Partial: ${incomplete.join(", ")}`}</Banner>}
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-295 px-(--s7) py-(--s6) max-[760px]:p-(--s4)">
          <LimitsSection />
          {isPhone && (
            <div className="mb-(--s4) flex flex-wrap items-center gap-(--s2)">
              <div className="flex items-center gap-(--s1)">
                <Button variant="ghost" size="icon" aria-label="Previous period" onClick={() => updateSearch({ back: usage.back + 1 })}>
                  <ChevronLeft />
                </Button>
                <span className="text-(length:--fs-sm) font-medium tabular-nums">{period}</span>
                <Button variant="ghost" size="icon" aria-label="Next period" disabled={usage.back === 0} onClick={() => updateSearch({ back: usage.back - 1 })}>
                  <ChevronRight />
                </Button>
              </div>
              <PopupSelect label="Range" value={usage.range} items={rangeItems} onValueChange={(value) => updateSearch({ range: value as Range, back: 0 })} />
              <PopupSelect label="Metric" value={metric} items={metricItems.filter((item) => item.value === metric || reported(item.value, rows))} onValueChange={(value) => updateSearch({ metric: value as Metric })} />
              {filterTrigger}
              {canReset && (
                <Button type="button" size="sm" variant="ghost" onClick={resetAll}>
                  Reset
                </Button>
              )}
            </div>
          )}

          {dataState === "error" ? null : dataState === "loading" ? (
            <div className="flex flex-col gap-(--s3)">
              <p className="text-(length:--fs-sm) text-(--fg2)">Loading…</p>
              <RowSkeleton lines={2} className="h-[190px]" />
            </div>
          ) : emptyRange && filtered ? (
            <Empty title="No usage matches these filters">
              <Button type="button" size="sm" onClick={clearFilters}>Clear filters</Button>
            </Empty>
          ) : emptyRange ? (
            <div className="flex flex-col gap-(--s6)">
              <div data-slot="usage-hero" className="min-w-0 flex-1" aria-live="polite">
                <h2 className="text-(length:--fs-sm) font-medium text-(--fg2)">{`${label} · ${period}`}</h2>
                <p className="text-(length:--fs-xs) text-(--fg3)">{exactRange}</p>
              </div>
              <Empty title={dataState === "partial" ? "No synced usage in this range" : "No usage in this range"}>
                {dataState === "partial" ? "Waiting for usage from the remaining machines." : `No recorded activity for ${exactRange}.`}
              </Empty>
            </div>
          ) : (
            <>
              <section aria-label="Usage chart">
                <div className="flex min-w-0 flex-wrap items-end gap-(--s5)">
                  <div data-slot="usage-hero" className="min-w-0 flex-1" aria-live="polite">
                    <h2 className="text-(length:--fs-sm) font-medium text-(--fg2)">
                      {`${label} · ${shown === null ? period : bucketLabel(win, shown, true)}`}
                    </h2>
                    <p className="text-(length:--fs-xs) text-(--fg3)">{exactRange}</p>
                    <p className="my-0.5 text-[28px] leading-tight font-semibold tracking-tight tabular-nums">{valueLabel(shown)}</p>
                    <p className="text-(length:--fs-sm) text-(--fg2) tabular-nums">
                      {metric === "cost" && (shown === null ? !costBuckets.size : !costBuckets.has(shown))
                        ? shown === null && costCoverage(sessions)
                        : shown === null
                          ? heroDetail(average, total, previousTotal, unit, win.range, compareWindow, metric === "cost" ? costCoverage(sessions) : "")
                          : bucketDetail(totals[shown]!, total, period, sessions.filter((session) => activeIn(session, win.starts[shown]!, bucketEnd(win, shown))).length)}
                    </p>
                  </div>
                  {!isPhone && (
                    <MetricTabs metric={metric} rows={rows} previous={previousRows} onPick={(value) => updateSearch({ metric: value })} />
                  )}
                </div>

                <UsageChart
                  win={win}
                  series={series}
                  totals={totals}
                  average={metric === "cost" && !costBuckets.size ? undefined : average}
                  kind={unit}
                  label={`${label} by ${byAgent ? "agent" : "model"}, ${period}`}
                  color={color}
                  hover={hover}
                  pinned={pinned}
                  onHover={setHover}
                  onPin={setPinned}
                />
                <ul aria-label="Legend" className="mt-(--s4) flex flex-wrap gap-x-(--s6) gap-y-(--s2)">
                  {series.map((entry, index) => (
                    <li key={entry.key}>
                      <Legend entry={entry} color={color(entry.key, index)} unit={unit} name={byAgent ? names.agent(entry.key) : names.model(entry.key)} onPick={byAgent ? () => setFilter({ agent: entry.key }) : undefined} />
                    </li>
                  ))}
                </ul>
              </section>

              <MostUsed className="mt-(--s7)" rows={rows} view={view} metric={metric} names={names} onFilter={setFilter} />
            </>
          )}
        </div>
      </div>
    </div>
  )
}

function heroDetail(average: number, total: number, previous: number, unit: Kind, range: Range, compareWindow: string, coverage: string) {
  const change = changeOf(total, previous)
  const since = range === "day" ? `the day before (${compareWindow})` : `last ${range} (${compareWindow})`
  return [
    `${range === "day" ? "Hourly" : "Daily"} average ${fmt(average, unit)}`,
    change !== undefined && `${change >= 0 ? "↑" : "↓"} ${Math.abs(change)}% from ${since}`,
    coverage,
  ].filter(Boolean).join(" · ")
}

function bucketDetail(value: number, total: number, period: string, count: number) {
  return `${total ? Math.round((value / total) * 100) : 0}% of ${period.toLowerCase()} · ${plural(count, "session")}`
}

// The toolbar's trailing tools: ‹ This Week › and Day · Week · Month.
function RangeControls({ range, back, period, children }: { range: Range; back: number; period: string; children: ReactNode }) {
  const navigate = useNavigate()
  const go = (next: { range?: Range; back?: number }) =>
    void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, range: next.range === "week" ? undefined : (next.range ?? prev.range), back: next.back || undefined }), replace: true })
  return (
    <ToolbarSlot>
      {children}
      <Button variant="ghost" size="icon" aria-label="Previous period" onClick={() => go({ back: back + 1 })}>
        <ChevronLeft />
      </Button>
      <span className="min-w-23 text-center text-(length:--fs-sm) tabular-nums max-[760px]:hidden">{period}</span>
      <Button variant="ghost" size="icon" aria-label="Next period" disabled={back === 0} onClick={() => go({ back: back - 1 })}>
        <ChevronRight />
      </Button>
      <SegmentedControl aria-label="Range" value={[range]} onValueChange={(value) => value[0] && go({ range: value[0] as Range, back: 0 })} className="ms-(--s3)">
        <SegmentedControlItem value="day">Day</SegmentedControlItem>
        <SegmentedControlItem value="week">Week</SegmentedControlItem>
        <SegmentedControlItem value="month">Month</SegmentedControlItem>
      </SegmentedControl>
    </ToolbarSlot>
  )
}

// The legend doubles as totals and filters to an agent.
function Legend({ entry, color, unit, name, onPick }: { entry: { key: string; total: number }; color: string; unit: Kind; name: string; onPick?: () => void }) {
  const body = (
    <>
      <span className="flex items-center gap-(--s3) text-(length:--fs-sm) text-(--fg2)">
        <span aria-hidden className="size-[9px] shrink-0 rounded-[3px]" style={{ background: color }} />
        {name}
      </span>
      <span className="ps-[15px] font-semibold tabular-nums">{fmt(entry.total, unit)}</span>
    </>
  )
  const className = "-mx-(--s3) -my-(--s2) flex flex-col gap-px rounded-(--r-row) px-(--s3) py-(--s2)"
  return onPick ? (
    <button type="button" onClick={onPick} className={cn(className, "items-start text-start hover:bg-(--hover)")}>
      {body}
    </button>
  ) : (
    <div className={className}>{body}</div>
  )
}

function MostUsed({ rows, view, metric, names, onFilter, className }: { rows: UsageHour[]; view: View; metric: Metric; names: Names; onFilter: (patch: View) => void; className?: string }) {
  // A filtered dimension has one row left, so it is not offered.
  const offered = dimensions.filter((dimension) => view[dimension] === undefined)
  const [chosen, setChosen] = useState<Dimension>("project")
  const dimension = offered.includes(chosen) ? chosen : offered[0]
  if (!dimension) return null
  const entries = [...totalsBy(rows, metric, dimensionKey[dimension])].filter(([, value]) => value > 0).sort((a, b) => b[1] - a[1]).slice(0, 5)
  const most = entries[0]?.[1] || 1
  return (
    <Section
      className={className}
      title="Most used"
      action={offered.length > 1 &&
        <SegmentedControl aria-label="Most used by" value={[dimension]} onValueChange={(value) => value[0] && setChosen(value[0] as Dimension)}>
          {offered.map((entry) => <SegmentedControlItem key={entry} value={entry}>{dimensionTitle[entry]}</SegmentedControlItem>)}
        </SegmentedControl>
      }
    >
      {entries.length === 0 ? (
        <p className="text-(length:--fs-sm) text-(--fg2)">Nothing in this range.</p>
      ) : (
        <ul className="-mx-(--s3) flex flex-col">
          {entries.map(([id, value]) => {
            const row = (
              <>
                {dimension === "agent" ? <AgentTile harness={id} state="idle" label={names.agent(id)} /> : <Folder aria-hidden className="size-3.5 shrink-0 text-(--fg2)" />}
                <span className="min-w-0 flex-1 truncate">{names.of(dimension, id)}</span>
                <span aria-hidden className="h-1.5 w-35 shrink-0 overflow-hidden rounded-full bg-(--track) max-[760px]:w-20">
                  <span className="block h-full rounded-full bg-(--accent)" style={{ width: `${Math.max(2, (value / most) * 100)}%` }} />
                </span>
                <span className="w-14 shrink-0 text-right text-(length:--fs-sm) text-(--fg2) tabular-nums">{fmt(value, metrics[metric].kind)}</span>
              </>
            )
            const rowClass = "flex h-(--row-h-2) min-w-0 items-center gap-(--s4) rounded-(--r-row) px-(--s3)"
            return (
              <li key={id} className="border-b-[0.5px] border-(--sep-soft) last:border-b-0">
                <button type="button" onClick={() => onFilter({ [dimension]: id })} className={cn(rowClass, "w-full text-start hover:bg-(--hover)")}>
                  {row}
                </button>
              </li>
            )
          })}
        </ul>
      )}
    </Section>
  )
}

// A metric with nothing recorded in the range is not offered.
const reported = (metric: Metric, rows: UsageHour[]) => (metric === "cost" ? reportsCost(rows) : rows.some((row) => metrics[metric].value(row) > 0))

// The metric switcher is the totals themselves: each tab shows its value and change, so choosing one is reading it.
function MetricTabs({ metric, rows, previous, onPick }: { metric: Metric; rows: UsageHour[]; previous: UsageHour[]; onPick: (metric: Metric) => void }) {
  return (
    <div role="group" aria-label="Metric" className="flex shrink-0 gap-(--s1) max-[1100px]:w-full max-[1100px]:overflow-x-auto">
      {(Object.entries(metrics) as [Metric, (typeof metrics)[Metric]][]).filter(([key]) => key === metric || reported(key, rows)).map(([key, entry]) => {
        const total = rows.reduce((sum, row) => sum + entry.value(row), 0)
        const change = changeOf(total, previous.reduce((sum, row) => sum + entry.value(row), 0))
        return (
          <button key={key} type="button" aria-pressed={metric === key} onClick={() => onPick(key)}
            className="group flex min-w-24 flex-col items-start rounded-(--r-ctl) px-(--s4) py-(--s2) text-start outline-none transition-colors duration-(--dur-1) hover:bg-(--hover) focus-visible:ring-2 focus-visible:ring-(--accent) aria-pressed:bg-(--accent-soft) aria-pressed:shadow-[inset_0_-2px_0_var(--accent)]">
            <span className="text-(length:--fs-xs) text-(--fg2) group-aria-pressed:text-(--fg)">{entry.label}</span>
            <span className="text-(length:--fs-lg) font-semibold tabular-nums group-aria-pressed:text-(--fg)">{key === "cost" && !reportsCost(rows) ? "Not reported" : fmt(total, entry.kind)}</span>
            <span className="text-(length:--fs-xs) text-(--fg3) tabular-nums">{change === undefined ? "—" : `${change > 0 ? "↑" : change < 0 ? "↓" : ""} ${Math.abs(change)}%`}</span>
          </button>
        )
      })}
    </div>
  )
}
