import { useDeferredValue, useState } from "react"
import { Link, getRouteApi, useMatchRoute, useNavigate } from "@tanstack/react-router"
import { Boxes, Compass, Plug, Puzzle, RefreshCw, Sparkles, type LucideIcon } from "lucide-react"
import { PopupSelect } from "@/components/kit/forms"
import { Banner, Empty, RowSkeleton } from "@/components/kit/feedback"
import { Button } from "@/components/ui/button"
import { ToolbarSlot, ToolbarTitle } from "@/features/shell/toolbar-slot"
import { GroupHeader, SearchField, SegmentedControl, SegmentedControlItem, SourceList, SourceRow } from "@/components/kit/list"
import { useMachineQueries, useMachines } from "@/features/machines/queries"
import { projectsQuery } from "@/features/sessions/queries"
import { plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { installedIn } from "./inspect"
import { agentpacksQuery, packagesQuery } from "./queries"
import { useLatest } from "./use-library"
import { SaveAgentpackSheet } from "./add-package-sheet"
import { PendingInstalls } from "./pending-installs"
import {
  arrangeLibrary,
  buildLibrary,
  parseFilter,
  parseSort,
  updateCheckSummary,
  type LibraryFilter,
  type LibraryItem,
  type LibrarySort,
  type LibraryType,
  type MCPItem,
} from "./model"
import { LoginGlyph, loginWords, useServerLogin } from "./mcp-inspector"

const route = getRouteApi("/_app/library")

// Three toolbar actions only fit a phone with their short names.
const wideOnly = "max-[760px]:hidden"

const filterTabs: { value: LibraryFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "skill", label: "Skills" },
  { value: "plugin", label: "Plugins" },
  { value: "mcp", label: "MCP" },
  { value: "agentpack", label: "Packs" },
]

const sortItems: { value: LibrarySort; label: string }[] = [
  { value: "type", label: "Type" },
  { value: "name", label: "Name" },
  { value: "updated", label: "Recently updated" },
  { value: "machine", label: "Machine" },
]

const glyphs: Record<LibraryType, LucideIcon> = { skill: Sparkles, plugin: Puzzle, mcp: Plug, agentpack: Boxes }

// Second line. Only real fields: project count first, then versions and machines (or launcher and pin for MCP).
// The commit is in the inspector; a hash in every row pushed the useful part out of view.
function detailLine(item: LibraryItem, updatable: boolean): string {
  const projects = plural(item.projects.length, "project")
  if (item.type === "mcp") {
    return [item.launcher, item.version ? `pinned ${item.version}` : "unpinned", projects].filter(Boolean).join(" · ")
  }
  if (item.type === "agentpack") {
    return [item.conflict && "Conflict", plural(item.revisions, "revision"), item.machines.join(", ")].filter(Boolean).join(" · ")
  }
  return [projects, updatable ? "Update available" : item.versions > 1 && plural(item.versions, "version"), item.machines.join(", ")].filter(Boolean).join(" · ")
}

function McpLogin({ item }: { item: MCPItem }) {
  const login = useServerLogin(item)
  if (!login) return null
  return (
    <span className="flex shrink-0 items-center gap-(--s1) text-(length:--fs-xs) text-(--fg2) sel:text-(--accent-fg)">
      <LoginGlyph login={login} />
      {loginWords[login]}
    </span>
  )
}

function LibraryRow({ item, updatable }: { item: LibraryItem; updatable: boolean }) {
  const matchRoute = useMatchRoute()
  const Glyph = glyphs[item.type]
  const selected =
    item.type === "agentpack"
      ? matchRoute({ to: "/library/agentpack/$id", params: { id: item.id } })
      : item.type === "mcp"
        ? matchRoute({ to: "/library/mcp/$name", params: { name: item.name } })
        : item.sources.some((module) => matchRoute({ to: "/library/package/$", params: { _splat: module } }))
  const link =
    item.type === "agentpack" ? (
      <Link to="/library/agentpack/$id" params={{ id: item.id }} search={true} />
    ) : item.type === "mcp" ? (
      <Link to="/library/mcp/$name" params={{ name: item.name }} search={true} />
    ) : (
      <Link to="/library/package/$" params={{ _splat: item.module }} search={true} />
    )

  return (
    <SourceRow render={link} selected={Boolean(selected)} className="h-(--row-h-2) max-[760px]:h-11">
      <Glyph aria-hidden className="shrink-0 text-(--fg2) sel:text-(--accent-fg)" />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate">{item.name}</span>
        <span className="truncate text-(length:--fs-sm) text-(--fg2) sel:text-(--accent-fg)">{detailLine(item, updatable)}</span>
      </span>
      {item.type === "mcp" && <McpLogin item={item} />}
    </SourceRow>
  )
}

export function LibraryList() {
  const machines = useMachines()
  const packages = useMachineQueries(packagesQuery)
  const agentpacks = useMachineQueries(agentpacksQuery)
  const projects = useMachineQueries(projectsQuery)
  const search = route.useSearch()
  const navigate = useNavigate()
  const matchRoute = useMatchRoute()
  const discovering = Boolean(matchRoute({ to: "/library/discover" }))
  const [saving, setSaving] = useState(false)

  const filter = parseFilter(search.type)
  const sort = parseSort(search.sort)
  const query = search.q ?? ""
  // The URL trails typing by a render, so the focused input shows its own draft and otherwise the URL.
  const [draft, setDraft] = useState<string>()
  const deferredQuery = useDeferredValue(query)

  const inputs = machines.map((machine) => ({
    machine,
    packages: packages.byMachine[machine.id]?.data ?? [],
    agentpacks: agentpacks.byMachine[machine.id]?.data ?? [],
    projects: projects.byMachine[machine.id]?.data ?? [],
  }))
  const items = buildLibrary(inputs)
  const view = arrangeLibrary(items, { filter, sort, query: deferredQuery })
  // Only installed packages can be updated, and each check is a GitHub request.
  const installedModules = [...new Set(inputs.flatMap((input) => input.projects.flatMap((row) => row.packages.map((pin) => pin.module))))]
  const [checking, setChecking] = useState(false)
  const latest = useLatest(inputs, installedModules, checking)
  const outdated = new Set(installedIn(inputs, installedModules).filter((row) => {
    const known = latest.byModule[row.module.toLowerCase()]
    return known && !known.current.includes(row.commit)
  }).map((row) => row.module.toLowerCase()))
  const updatable = (item: LibraryItem) => (item.type === "skill" || item.type === "plugin") && item.sources.some((module) => outdated.has(module.toLowerCase()))
  const updates = items.filter(updatable).length
  const summary = checking && !latest.checking ? updateCheckSummary({ checked: latest.checkedCount, failed: latest.failedCount, updates }) : undefined
  const checked = summary?.label
  // Status bar totals cover the whole library, so search and type do not change them.
  const totals = arrangeLibrary(items, { filter: "all", sort: "type", query: "" }).counts
  const loading = packages.firstLoadPending || agentpacks.firstLoadPending || projects.firstLoadPending
  const queries = [packages, agentpacks, projects]
  const stale = machines.filter((machine) => queries.some((entry) => entry.byMachine[machine.id]?.needsUpdate))
  const offlineWithData = machines.filter(
    (machine) => !machine.online && !stale.includes(machine) && queries.some((entry) => entry.byMachine[machine.id]?.data !== undefined),
  )

  // Search, type and sort live in the URL. Replace, so each keystroke does not add history.
  function patch(values: { q?: string; type?: string; sort?: string }) {
    void navigate({ to: ".", search: (prev) => ({ ...prev, ...values }), replace: true })
  }

  function chooseFilter(value: unknown[]) {
    const next = value[0]
    // Clicking the active tab empties the value. Keep the filter then.
    if (typeof next !== "string") return
    patch({ type: next === "all" ? undefined : next })
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <ToolbarTitle title="Library" subtitle={`${plural(totals.all, "item")} on ${plural(machines.length, "machine")}`} />
      <ToolbarSlot>
        <Button
          type="button"
          aria-label={checked ?? "Check for updates"}
          disabled={latest.checking}
          onClick={() => (!checking ? setChecking(true) : summary?.hasFailures ? latest.refetchFailed() : latest.refetch())}
        >
          <RefreshCw aria-hidden className={cn(latest.checking && "animate-spin motion-reduce:animate-none")} />
          {checked ?? <><span className={wideOnly}>Check for updates</span><span className="min-[761px]:hidden">Updates</span></>}
        </Button>
        <Button type="button" aria-label="Add package…" onClick={() => void navigate({ to: ".", search: (prev) => ({ ...prev, add: "1" }) })}>
          Add<span className={wideOnly}> package</span>…
        </Button>
        <Button type="button" aria-label="Save agentpack…" onClick={() => setSaving(true)}>
          Save<span className={wideOnly}> agentpack</span>…
        </Button>
      </ToolbarSlot>
      <div className="@container flex shrink-0 flex-col gap-(--s3) p-(--s3)">
        <SearchField
            aria-label="Search library"
            placeholder="Search"
            value={draft ?? query}
            onFocus={() => setDraft(query)}
            onBlur={() => setDraft(undefined)}
            onChange={(event) => {
              setDraft(event.target.value)
              patch({ q: event.target.value || undefined })
            }}
          />
        <SegmentedControl value={[filter]} onValueChange={chooseFilter} aria-label="Type" className="w-full">
          {filterTabs.map((tab) => (
            <SegmentedControlItem key={tab.value} value={tab.value} className="min-w-0 flex-1 gap-(--s1) px-(--s1)">
              {tab.label}
              <span className="text-(length:--fs-xs) text-(--fg3) @max-[22rem]:hidden">{view.counts[tab.value]}</span>
            </SegmentedControlItem>
          ))}
        </SegmentedControl>
        <div className="flex min-w-0 items-center justify-between gap-(--s3) text-(length:--fs-xs) text-(--fg2)">
          <span aria-hidden>Sort</span>
          <PopupSelect
            label="Sort"
            value={sort}
            items={sortItems}
            onValueChange={(next) => patch({ sort: next === "type" ? undefined : next })}
          />
        </div>
      </div>

      <SourceList aria-label="Library" className="min-h-0 flex-1">
        <SourceRow data-ui="sidebar.library-discover" render={<Link to="/library/discover" search={true} />} selected={discovering}>
          <Compass aria-hidden className="shrink-0 text-(--fg2) sel:text-(--accent-fg)" />
          <span className="min-w-0 flex-1 truncate">Discover</span>
        </SourceRow>
        <PendingInstalls />
        {stale.length > 0 && <Banner>{`${stale.map((machine) => machine.name).join(", ")} ${stale.length === 1 ? "needs" : "need"} an update to show the library.`}</Banner>}
        {machines.map((machine) => {
          const error = !stale.includes(machine) && queries.map((entry) => entry.errors[machine.id]).find(Boolean)
          return error ? <Banner key={machine.id} tone="danger">{`Couldn't load library from ${machine.name}: ${error.message}`}</Banner> : null
        })}
        {offlineWithData.length > 0 && (
          <Banner>
            {`${offlineWithData.map((machine) => machine.name).join(", ")} ${offlineWithData.length === 1 ? "is" : "are"} offline. Showing last known library.`}
          </Banner>
        )}
        {!loading && view.groups.length === 0 &&
          (items.length === 0 ? (
            <Empty title="Nothing in the library yet">
              Skills, plugins, MCP servers and agentpacks from your machines appear here.
            </Empty>
          ) : (
            <Empty title="No matches">
              <div className="flex flex-col items-center gap-(--s3)">
                <span>Try another search or type.</span>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    setDraft(undefined)
                    patch({ q: undefined, type: undefined })
                  }}
                >
                  Clear filters
                </Button>
              </div>
            </Empty>
          ))}
        {view.groups.map((group) => (
          <div key={group.key}>
            {group.label && (
              <GroupHeader>
                <span className="min-w-0 flex-1 truncate">{group.label}</span>
                <span className="shrink-0 font-normal text-(--fg3)">{group.items.length}</span>
              </GroupHeader>
            )}
            {group.items.map((item) => (
              <LibraryRow key={item.key} item={item} updatable={updatable(item)} />
            ))}
          </div>
        ))}
        {/* Below what has loaded, so rows do not jump as each slower machine answers. */}
        {loading && [0, 1, 2].map((index) => <RowSkeleton key={index} lines={2} />)}
      </SourceList>
      {saving && <SaveAgentpackSheet open onOpenChange={setSaving} />}
    </div>
  )
}
