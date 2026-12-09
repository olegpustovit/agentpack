import { useMachines, useReplicatedQueries } from "@/features/machines/queries"
import type { LimitSnapshot, LimitWindow } from "@/lib/api-types"
import { limitsQuery } from "./queries"

export type LimitReport = { id: string; name: string; snapshot: LimitSnapshot }

export type ProviderGroup = {
  provider: string
  selected: LimitReport
  others: LimitReport[]
  usable: boolean
}

export const STALE_LIMIT_MS = 3_600_000

// Go sends a nil slice as null, so an empty snapshot can arrive without windows.
export function windowsOf(snapshot: LimitSnapshot): LimitWindow[] {
  return snapshot.windows ?? []
}

// When the machine last measured these, in ms since epoch. Older peers may not say.
export function observedAt(snapshots: LimitSnapshot[], fallback: number): number {
  const times = snapshots.map((snapshot) => Date.parse(snapshot.observed_at ?? "")).filter((time) => time > 0)
  return times.length ? Math.max(...times) : fallback
}

export function usable(snapshot: LimitSnapshot): boolean {
  return snapshot.state === "available" && windowsOf(snapshot).length > 0
}

export function resetPassed(window: LimitWindow, now: number): boolean {
  const at = Date.parse(window.reset_at ?? "")
  return !Number.isNaN(at) && at <= now
}

export function isWindowStale(window: LimitWindow, observedMs: number, now: number): boolean {
  return resetPassed(window, now) || (observedMs > 0 && now - observedMs > STALE_LIMIT_MS)
}

function hasCurrentWindow(snapshot: LimitSnapshot, now: number): boolean {
  return windowsOf(snapshot).some((window) => !resetPassed(window, now))
}

// The CLI is absent on that machine, which says nothing about the provider. Matched on text because
// peers on older versions report it the same way, with no separate state.
function missing(report: LimitReport): boolean {
  return report.snapshot.error?.endsWith("CLI not found") === true
}

// One account per provider: prefer a fresh non-expired usable report by observed_at, then any usable report,
// then one whose CLI answered with an error, then one that has the CLI at all.
export function selectReport(reports: LimitReport[], now = Date.now()): LimitReport {
  const available = reports.filter((report) => usable(report.snapshot))
  if (available.length > 0) {
    return [...available].sort((a, b) => {
      const freshDiff = Number(hasCurrentWindow(b.snapshot, now)) - Number(hasCurrentWindow(a.snapshot, now))
      if (freshDiff !== 0) return freshDiff
      return observedAt([b.snapshot], 0) - observedAt([a.snapshot], 0)
    })[0]!
  }
  return (
    reports.find((report) => report.snapshot.state === "error" && !missing(report)) ??
    reports.find((report) => !missing(report)) ??
    reports[0]!
  )
}

export function providerGroups(reports: LimitReport[], now = Date.now()): ProviderGroup[] {
  const byProvider = new Map<string, LimitReport[]>()
  for (const report of reports) {
    const provider = report.snapshot.harness
    byProvider.set(provider, [...(byProvider.get(provider) ?? []), report])
  }
  // A provider whose CLI no machine has is not a limit worth a card.
  return [...byProvider].filter(([, list]) => list.some((report) => !missing(report))).map(([provider, list]) => {
    const selected = selectReport(list, now)
    return { provider, selected, others: list.filter((report) => report !== selected && !missing(report)), usable: usable(selected.snapshot) }
  })
}

// Null when the provider reports neither field; clamped so the meter and label agree.
export function remainingPercent(window: LimitWindow): number | undefined {
  const left = window.remaining_percent ?? (window.used_percent == null ? undefined : 100 - window.used_percent)
  return left === undefined ? undefined : Math.min(100, Math.max(0, left))
}

// Countdown in whole minutes, up so a pending reset never reads "0 m".
export function untilText(ms: number): string {
  const minutes = Math.max(1, Math.ceil(ms / 60_000))
  if (minutes < 60) return `${minutes} m`
  const hours = Math.floor(minutes / 60)
  if (hours < 48) return `${hours} h ${minutes % 60} m`
  return `${Math.floor(hours / 24)} d ${hours % 24} h`
}

// A reset that has passed is "refreshing…": the next poll brings the new numbers, so no absolute time is shown.
export function resetText(window: LimitWindow, now: number): { text: string; refreshing: boolean } {
  const at = Date.parse(window.reset_at ?? "")
  if (Number.isNaN(at)) return { text: window.reset_text ?? "", refreshing: false }
  const remaining = at - now
  if (remaining <= 0) return { text: "refreshing…", refreshing: true }
  return { text: `resets in ${untilText(remaining)}`, refreshing: false }
}

// The shortest way to say when it comes back: minutes under an hour, then the clock, the weekday, the date.
export function resetAt(window: LimitWindow, now: number): string {
  const at = Date.parse(window.reset_at ?? "")
  if (Number.isNaN(at) || at <= now) return resetText(window, now).text
  const ms = at - now
  if (ms < 3_600_000) return resetText(window, now).text
  const target = new Date(at)
  const clock = target.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })
  if (ms < 86_400_000) return `resets ${clock}`
  if (ms < 6 * 86_400_000) return `resets ${target.toLocaleDateString(undefined, { weekday: "short" })} ${clock}`
  return `resets ${target.toLocaleDateString(undefined, { month: "short", day: "numeric" })}`
}

// Providers report a missing login as an error message; there is no separate auth state.
const loginError = /login|sign.?in|authentication|signed out/i
export function needsLogin(snapshot: LimitSnapshot): boolean {
  return snapshot.state === "error" && loginError.test(snapshot.error ?? "")
}

// The usable window with the least left across providers, which the sidebar and the Limits hero lead with.
export function tightestWindow(groups: ProviderGroup[], now = Date.now()): { group: ProviderGroup; window: LimitWindow; left: number } | undefined {
  let best: { group: ProviderGroup; window: LimitWindow; left: number } | undefined
  for (const group of groups) {
    if (!group.usable) continue
    for (const window of windowsOf(group.selected.snapshot)) {
      // A window whose reset passed no longer limits anything.
      if (resetPassed(window, now)) continue
      const left = remainingPercent(window)
      if (left !== undefined && (!best || left < best.left)) best = { group, window, left }
    }
  }
  return best
}

// When the window runs out at the pace used since it opened; undefined when that is after its reset or unknown.
export function runsOutAt(window: LimitWindow, now: number): number | undefined {
  const reset = Date.parse(window.reset_at ?? "")
  const left = remainingPercent(window)
  // A used-up window is not "running out".
  if (!window.duration_seconds || Number.isNaN(reset) || !left || reset <= now) return undefined
  const elapsed = window.duration_seconds * 1000 - (reset - now)
  const used = 100 - left
  if (elapsed <= 0 || used <= 0) return undefined
  const end = now + (left / used) * elapsed
  return end < reset ? end : undefined
}

export function paceText(window: LimitWindow, now: number): { text: string; warn: boolean } {
  const end = runsOutAt(window, now)
  if (end !== undefined) return { text: `runs out in ~${untilText(end - now)}`, warn: true }
  return { text: window.duration_seconds && window.reset_at ? "On pace" : "", warn: false }
}

// `windows` leads with the tightest, which is `window`, then at most two more, tightest first and none full.
export type AgentLimit = { provider: string; left?: number; window?: LimitWindow; windows: LimitWindow[]; observed: number }

// Rows in a fixed order, so an agent keeps its place as readings change.
const order = ["claude", "codex", "cursor", "grok", "opencode", "omp", "agy"]
// Both lists on Usage follow it; an agent it does not name goes last.
export const cliRank = (id: string) => order.indexOf(id) >>> 0

// One leading number per agent: its tightest window from the newest reading, or a sign-in row when that is all any machine says.
// OMP has no row: its windows are the Codex and Cursor accounts it borrows, which have their own.
export function agentLimits(groups: ProviderGroup[], now = Date.now()): AgentLimit[] {
  return groups.filter((group) => group.provider !== "omp").flatMap((group): AgentLimit[] => {
    const observed = observedAt([group.selected.snapshot], 0)
    // A window whose reset passed is still the newest number until the next reading arrives.
    const tight = tightestWindow([group], now) ?? tightestWindow([group], 0)
    if (tight) {
      const rest = windowsOf(group.selected.snapshot).filter((window) => window !== tight.window && Math.round(remainingPercent(window) ?? 100) < 100)
        .sort((a, b) => remainingPercent(a)! - remainingPercent(b)!).slice(0, 2)
      return [{ provider: group.provider, left: tight.left, window: tight.window, windows: [tight.window, ...rest], observed }]
    }
    return [group.selected, ...group.others].some((report) => needsLogin(report.snapshot)) ? [{ provider: group.provider, windows: [], observed }] : []
  }).sort((a, b) => cliRank(a.provider) - cliRank(b.provider))
}

// Every machine's replicated report, grouped per provider. `only` keeps one machine's reports.
export function useLimitGroups(only?: string) {
  const machines = useMachines()
  const queries = useReplicatedQueries(limitsQuery)
  const reports: LimitReport[] = machines.filter((machine) => !only || machine.id === only).flatMap((machine) =>
    (queries.byMachine[machine.id]?.data ?? []).map((snapshot) => ({ id: machine.id, name: machine.name, snapshot })),
  )
  return { machines, queries, groups: providerGroups(reports) }
}
