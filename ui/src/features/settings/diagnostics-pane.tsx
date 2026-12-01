import { useState } from "react"
import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { getRouteApi } from "@tanstack/react-router"
import { KeyValue, Section } from "@/components/kit/data"
import { Empty, RowSkeleton } from "@/components/kit/feedback"
import { Field, FieldError, FieldGrid, FieldLabel, FormGroup, FormRow } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem, SourceList, SourceRow } from "@/components/kit/list"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { api, LOCAL, routeMissing } from "@/lib/api"
import { array, number, object, optional, string } from "@/lib/validate"
import { plural, relativeTime } from "@/lib/format"
import { hud } from "@/lib/hud"
import catalog from "@/generated/ui-catalog.json"
import { issuesQuery, issueFilters, issueLabels, issueStatus, resolutionError, type DiagnosticIssue, type IssueFilter } from "./diagnostics-model"
import { LoadError, Pane } from "./panes"

const issueQuery = (fingerprint: string) => queryOptions({
  queryKey: ["diagnostics", "issue", fingerprint],
  queryFn: () => api<DiagnosticIssue>(`/api/logs/issues/${encodeURIComponent(fingerprint)}`),
})

// State events refetch diagnostics; the poll covers only a dropped stream.
const pollUnlessLive = (live: boolean) => (live ? false : 30_000)
const route = getRouteApi("/_app/settings/$pane")

export function DiagnosticsPane() {
  const { issue: selected, status: statusParam } = route.useSearch()
  const navigate = route.useNavigate()
  const [highlighted, setHighlighted] = useState(selected)
  const status = issueFilters.find((filter) => filter === statusParam) ?? "open"
  return (
    <Pane title="Diagnostics">
      {selected ? (
        <IssueDetail key={selected} fingerprint={selected} back={() => {
          setHighlighted(selected)
          void navigate({ replace: true, search: (previous) => ({ ...previous, issue: undefined }) })
        }} />
      ) : (
        <div className="flex min-w-0 flex-col gap-(--s4)">
          <SegmentedControl aria-label="Issue status" value={[status]} onValueChange={(values) => {
            const next = issueFilters.find((item) => item === values[0])
            if (next) void navigate({ replace: true, search: (previous) => ({ ...previous, status: next === "open" ? undefined : next }) })
          }}>
            {issueFilters.map((item) => <SegmentedControlItem key={item} value={item}>{issueLabels[item]}</SegmentedControlItem>)}
          </SegmentedControl>
          <IssueList status={status} highlighted={highlighted} select={(issue) => {
            setHighlighted(issue)
            void navigate({ search: (previous) => ({ ...previous, issue }) })
          }} />
          <InterfaceUsage />
        </div>
      )}
    </Pane>
  )
}

function IssueList({ status, highlighted, select }: { status: IssueFilter; highlighted?: string; select: (fingerprint: string) => void }) {
  const issues = useQuery({ ...issuesQuery(status), refetchInterval: pollUnlessLive(useEventsConnected()) })
  if (issues.error) return <LoadError what="diagnostic issues" error={issues.error} retry={() => void issues.refetch()} />
  if (!issues.data) return <RowSkeleton lines={2} />
  if (!issues.data.length) return <Empty title={status === "all" ? "No recorded issues" : `No ${status} issues`}>Recorded failures appear here. Choose another status to see earlier issues.</Empty>
  return (
    <SourceList aria-label="Diagnostic issues">
      {issues.data.map((issue) => (
        <SourceRow key={issue.fingerprint} selected={issue.fingerprint === highlighted} autoFocus={issue.fingerprint === highlighted} onClick={() => select(issue.fingerprint)} className="h-auto min-h-(--row-h-2) flex-col items-stretch gap-(--s1) py-(--s2)">
          <span className="truncate" title={issue.title}>{issue.title}</span>
          <span className="truncate text-(length:--fs-sm) text-(--fg2)">
            {issueStatus(issue)} · {plural(issue.count, "occurrence")} · {plural(issue.counts.length, "machine")} · {relativeTime(new Date(issue.last_seen))}
          </span>
        </SourceRow>
      ))}
    </SourceList>
  )
}

type IssueChange = { action: "resolve" | "reopen" | "ignore"; version?: string; note?: string }

function IssueDetail({ fingerprint, back }: { fingerprint: string; back: () => void }) {
  const queryClient = useQueryClient()
  const result = useQuery({ ...issueQuery(fingerprint), refetchInterval: pollUnlessLive(useEventsConnected()) })
  const machines = useMachines()
  const local = useQuery(identityQuery).data?.node
  const [resolving, setResolving] = useState(false)
  const [version, setVersion] = useState("")
  const [note, setNote] = useState("")
  const [validation, setValidation] = useState("")
  const update = useMutation({
    mutationFn: ({ action, ...body }: IssueChange) => api<DiagnosticIssue>(`/api/logs/issues/${encodeURIComponent(fingerprint)}/${action}`, { machine: LOCAL, body }),
    onSuccess: (issue) => {
      queryClient.setQueryData(issueQuery(fingerprint).queryKey, issue)
      void queryClient.invalidateQueries({ queryKey: ["diagnostics", "issues"] })
      setResolving(false)
      setValidation("")
    },
    onError: (error, input) => {
      if (input.action !== "resolve") hud.error(`Couldn't ${input.action} the issue: ${error.message}`, () => update.mutate(input))
    },
  })
  const issue = result.data
  const error = validation || update.error?.message
  const machineName = (id: string) => local?.id === id ? local.name : machines.find((machine) => machine.id === id)?.name
  return (
    <div className="flex min-w-0 flex-col gap-(--s5)">
      <div><Button variant="ghost" autoFocus onClick={back}>Back to issues</Button></div>
      {result.error ? <LoadError what="the issue" error={result.error} retry={() => void result.refetch()} /> : !issue ? <RowSkeleton lines={2} /> : <>
        <h2 className="break-words font-semibold">{issue.title}</h2>
        <dl className="flex min-w-0 flex-col gap-(--s3)">
          <KeyValue label="Status">{issueStatus(issue)}</KeyValue>
          <KeyValue label="Occurrences">{issue.count.toLocaleString()}</KeyValue>
          <KeyValue label="Machines">{issue.counts.map((count) => machineName(count.node_id) ?? count.node_id).join(", ")}</KeyValue>
          <KeyValue label="First seen"><time dateTime={issue.first_seen}>{new Date(issue.first_seen).toLocaleString()}</time></KeyValue>
          <KeyValue label="Last seen"><time dateTime={issue.last_seen}>{new Date(issue.last_seen).toLocaleString()}</time></KeyValue>
          {issue.resolved_version && <KeyValue label="Fix version">{issue.resolved_version}</KeyValue>}
          {issue.note && <KeyValue label="Note">{issue.note}</KeyValue>}
        </dl>
        {resolving ? (
          <form onSubmit={(event) => {
            event.preventDefault()
            const message = resolutionError(version)
            setValidation(message)
            if (!message) update.mutate({ action: "resolve", version: version.trim(), note: note.trim() })
          }}>
            <FieldGrid>
              <Field data-invalid={validation ? "true" : undefined}>
                <FieldLabel htmlFor="fix-version">Fix version</FieldLabel>
                <Input id="fix-version" value={version} onChange={(event) => { setVersion(event.target.value); setValidation("") }} placeholder="v0.14.2" maxLength={256} autoFocus aria-invalid={!!validation} aria-describedby={error ? "resolution-help resolution-error" : "resolution-help"} disabled={update.isPending} />
              </Field>
              <p id="resolution-help" className="text-(length:--fs-sm) text-(--fg2)">A new occurrence at or after this version reopens the issue.</p>
              <Field>
                <FieldLabel htmlFor="fix-note">Note (optional)</FieldLabel>
                <Input id="fix-note" value={note} onChange={(event) => setNote(event.target.value)} maxLength={4096} disabled={update.isPending} />
              </Field>
              {error && <FieldError id="resolution-error">{error}</FieldError>}
              <div className="flex justify-end gap-(--s3)">
                <Button type="button" variant="ghost" disabled={update.isPending} onClick={() => setResolving(false)}>Cancel</Button>
                <Button type="submit" disabled={update.isPending}>{update.isPending ? "Resolving…" : "Resolve issue"}</Button>
              </div>
            </FieldGrid>
          </form>
        ) : (
          <div className="flex flex-col gap-(--s3)">
            {issue.status !== "resolved" && <div className="flex flex-wrap items-center gap-(--s3)"><Button aria-describedby="resolve-effect" disabled={update.isPending} onClick={() => { update.reset(); setResolving(true) }}>Resolve…</Button><span id="resolve-effect" className="text-(length:--fs-sm) text-(--fg2)">Record the version that contains the fix.</span></div>}
            {issue.status !== "open" && <div className="flex flex-wrap items-center gap-(--s3)"><Button aria-describedby="reopen-effect" disabled={update.isPending} onClick={() => update.mutate({ action: "reopen" })}>Reopen</Button><span id="reopen-effect" className="text-(length:--fs-sm) text-(--fg2)">Put this issue back in the Open list.</span></div>}
            {issue.status !== "ignored" && <div className="flex flex-wrap items-center gap-(--s3)"><Button aria-describedby="ignore-effect" variant="ghost" disabled={update.isPending} onClick={() => update.mutate({ action: "ignore" })}>Ignore</Button><span id="ignore-effect" className="text-(length:--fs-sm) text-(--fg2)">Move it to Ignored. You can reopen it later.</span></div>}
          </div>
        )}
        <Section title="Machines">
          <dl className="flex min-w-0 flex-col gap-(--s3)">
            {issue.counts.map((count) => <KeyValue key={count.node_id} label={machineName(count.node_id) ?? "Machine"}><code className="break-all">{count.node_id}</code> · {plural(count.count, "occurrence")} · {count.last_version || "Version unknown"}</KeyValue>)}
          </dl>
        </Section>
        {issue.sample && <details className="min-w-0 rounded-(--r-pop) border-[0.5px] border-(--sep) p-(--s4)">
          <summary className="cursor-pointer font-medium">Sample event</summary>
          <p className="mt-(--s3) break-all text-(length:--fs-sm) text-(--fg2)">Fingerprint <code>{issue.fingerprint}</code></p>
          <pre className="mt-(--s3) max-w-full overflow-auto whitespace-pre-wrap break-words text-(length:--fs-sm)">{JSON.stringify(issue.sample, null, 2)}</pre>
        </details>}
        {!!issue.recent_traces?.length && <Section title="Recent traces"><ul className="flex flex-col gap-(--s2)">{issue.recent_traces.map((trace) => <li key={trace}><code className="break-all">{trace}</code></li>)}</ul></Section>}
      </>}
    </div>
  )
}

type UsageRow = { id: string; area: string; label: string; uses: number; days: number }
const catalogIds = catalog as string[]

const usageQuery = queryOptions({
  queryKey: ["diagnostics", "ui-usage"],
  // Go sends null for an empty list; a peer with another shape fails this section only.
  queryFn: async () => {
    const data = object(await api<unknown>("/api/ui-usage", { query: { days: "30" } }), "ui usage")
    return {
      days: number(data.days, "days"),
      rows: (optional(data.rows, "rows", array) ?? []).map((value, index) => {
        const row = object(value, `rows[${index}]`)
        return { id: string(row.id, "id"), uses: number(row.uses, "uses"), days: number(row.days, "days") }
      }),
      viewed: (optional(data.viewed, "viewed", array) ?? []).map((value) => string(value, "viewed")),
    }
  },
  staleTime: 5 * 60_000,
})

function controlName(id: string) {
  const [area, ...rest] = id.split(".")
  return { area: area || id, label: rest.join(" ").replace(/-/g, " ") || id }
}

function screenOf(id: string) {
  if (id.startsWith("toolbar.") || id.startsWith("key.")) return "*"
  if (id.startsWith("settings.") || id.startsWith("machine.")) return "system"
  if (id.startsWith("sidebar.library") || id.includes("library")) return "library"
  return "sessions"
}

function viewedScreens(viewed: string[]) {
  const screens = new Set<string>()
  for (const id of viewed) {
    if (id.includes("sessions")) screens.add("sessions")
    if (id.includes("library")) screens.add("library")
    if (id.includes("settings") || id.includes("usage") || id.includes("machines") || id.includes("system")) screens.add("system")
  }
  return screens
}

// What this gateway's browsers use, by control: the evidence for keeping, moving or removing one.
function InterfaceUsage() {
  const usage = useQuery(usageQuery)
  const [all, setAll] = useState(false)
  if (usage.error) {
    if (routeMissing(usage.error)) return <Empty title="Needs update">Update agentpack on this gateway to see interface use.</Empty>
    return <LoadError what="interface usage" error={usage.error} retry={() => void usage.refetch()} />
  }
  if (!usage.data) return <RowSkeleton lines={2} />
  const { days, rows, viewed } = usage.data
  const enriched: UsageRow[] = rows.map((row) => ({ id: row.id, ...controlName(row.id), uses: row.uses, days: row.days }))
  const used = new Set(rows.map((row) => row.id))
  const screens = viewedScreens(viewed)
  // shortcut: unused only checks coarse sessions/library/system screens, upgrade when catalog carries routes
  const unused = catalogIds.filter((id) => {
    if (used.has(id)) return false
    const screen = screenOf(id)
    return screen === "*" || screens.has(screen)
  }).map((id) => ({ id, ...controlName(id) }))
  const top = all ? enriched : enriched.slice(0, 8)
  return (
    <>
      <FormGroup title={`Interface use · last ${plural(days, "day")}`}
        action={enriched.length > 8 && <Button type="button" size="sm" variant="ghost" onClick={() => setAll(!all)}>{all ? "Show less" : `Show all ${enriched.length}`}</Button>}
        footer="Clicks and shortcuts per control on browsers signed in here. No text, titles, prompts or paths are recorded.">
        {top.map((row) => (
          <FormRow key={row.id} label={row.label} description={row.area}>
            <span className="tabular-nums">{row.uses}</span>
            <span className="w-24 text-end text-(length:--fs-sm) tabular-nums text-(--fg3)">{`${row.days} of ${days} days`}</span>
          </FormRow>
        ))}
      </FormGroup>
      {unused.length > 0 && (
        <FormGroup title={`Not used · ${unused.length}`} footer="Shown on screen but never clicked in this window: candidates to remove or fold into a menu.">
          {unused.map((row) => <FormRow key={row.id} label={row.label} description={row.area} />)}
        </FormGroup>
      )}
    </>
  )
}
