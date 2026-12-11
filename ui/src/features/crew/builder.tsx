import { useRef, useState, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, useNavigate, useRouter } from "@tanstack/react-router"
import { FieldError } from "@/components/kit/forms"
import { RowSkeleton } from "@/components/kit/feedback"
import { identityQuery, useMachineQueries, useMachines } from "@/features/machines/queries"
import { hero, meta, pane, pick, primary, quiet, word } from "@/features/sessions/galley"
import { Picker } from "@/features/sessions/picker"
import { projectsQuery } from "@/features/sessions/queries"
import { mergeProjects } from "@/features/sessions/rules"
import { saveProvisionalThread } from "@/features/threads/queries"
import { LOCAL } from "@/lib/api"
import { newIntentID } from "@/lib/intent"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { BODY, EYES, MOUTHS, generate, type Traits } from "./generator"
import {
  overlap,
  projectLabel,
  useCreateAgent,
  useCrewAgents,
  useDeleteAgent,
  useUpdateAgent,
  type BuildsPolicy,
  type CrewAgent,
} from "./queries"

const randomSeed = () => (Math.random() * 1e6) | 0
const title = (value: string) => value[0]!.toUpperCase() + value.slice(1)
// New chat's field: surface fill, ink rule under the focused one.
const field = "w-full min-w-0 border-b-2 border-(--text) bg-(--surface) px-(--s4) text-(length:--t-body) outline-none placeholder:text-(--text2) focus:shadow-[inset_0_-1px_0_var(--text)]"

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid min-h-(--ctl) grid-cols-[120px_minmax(0,1fr)] items-center gap-(--s3)">
      <span className={meta}>{label}</span>
      <div className="min-w-0">{children}</div>
    </div>
  )
}

function Choose({ label, value, options, onPick }: { label: string; value: string; options: { value: string; label: string }[]; onPick: (value: string) => void }) {
  return (
    <Row label={label}>
      <Picker label={label} className={pick} current={value} value={options.find((option) => option.value === value)?.label ?? value} items={options} onPick={onPick} />
    </Row>
  )
}

// One build scope line with its × remove button.
function Scope({ remove, onRemove, children }: { remove: string; onRemove: () => void; children: ReactNode }) {
  return (
    <div className="flex min-h-(--ctl) items-center gap-x-(--s3) text-(length:--t-body)">
      <span className="min-w-0 wrap-anywhere">{children}</span>
      <button type="button" aria-label={remove} className="min-h-(--ctl) cursor-pointer px-(--s3) hover:bg-(--press)" onClick={onRemove}>×</button>
    </div>
  )
}

const BUILDS: { value: BuildsPolicy; label: string }[] = [
  { value: "never", label: "Never builds" },
  { value: "ask", label: "Asks before starting a build" },
  { value: "auto", label: "Starts builds on its own" },
]
const words = (values: readonly string[]) => values.map((value) => ({ value, label: title(value) }))

const EXAMPLES = ["Tell me when main breaks on CI", "Every morning, summarise what my builds did", "Review my open PRs and flag risky ones"]

export function NewAgent() {
  const [job, setJob] = useState("")
  const [name, setName] = useState("")
  const [seed, setSeed] = useState(randomSeed)
  const [tried, setTried] = useState(false)
  const input = useRef<HTMLTextAreaElement>(null)
  const navigate = useNavigate()
  const router = useRouter()
  // Opens a thread with the job as its first message, unless the person has moved on while it saved.
  const createAgent = useCreateAgent((intent, created) => {
    const location = router.state.location
    if (location.pathname !== "/agents/crew" || !("saved" in location.search) || location.search.saved !== intent) return
    const id = "pending-" + newIntentID()
    saveProvisionalThread(id, { title: created.job.split("\n")[0]!.slice(0, 48), agents: [created.id], lead: created.id, wanted: created.id },
      { id: newIntentID(), text: created.job, to: [created.id] })
    void navigate({ to: "/agents/t/$threadId", params: { threadId: id }, replace: true })
  })

  function onSubmit(event: React.FormEvent) {
    event.preventDefault()
    if (!job.trim()) return setTried(true)
    const id = "pending-" + newIntentID()
    createAgent.mutate({ name: name.trim() || undefined, job: job.trim(), seed, traits: {} }, id)
    void navigate({ to: "/agents/crew", search: { saved: id } })
  }

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form noValidate aria-label="New agent" className={cn(pane, "gap-(--s5)")} onSubmit={onSubmit}>
        <div className="flex flex-col items-start gap-(--s2)">
          <Link to="/agents/crew" data-ui="toolbar.back" className={word}>‹ Crew</Link>
          <h1 tabIndex={-1} className={hero}>New agent</h1>
        </div>
        <div className="flex items-center gap-(--s5)">
          <Crew seed={seed} traits={{}} size={96} label={name.trim() || "New agent"} />
          <div className="flex min-w-0 flex-1 flex-col items-start gap-(--s2)">
            <input aria-label="Name" placeholder="Name" maxLength={18} value={name} onChange={(event) => setName(event.target.value)} className={cn(field, "h-(--ctl)")} />
            <div className="flex items-center gap-(--s4)">
              <button type="button" onClick={() => setSeed(randomSeed())} className={word}>Shuffle</button>
              <input type="number" min={0} aria-label="Seed" value={seed} onChange={(event) => setSeed(Math.max(0, event.target.valueAsNumber || 0))} className={cn(field, "h-(--ctl) w-28!")} />
            </div>
          </div>
        </div>
        <div>
          <textarea ref={input} autoFocus rows={3} aria-label="What should it do?" placeholder="What should it do?" aria-invalid={(tried && !job.trim()) || undefined}
            value={job} onChange={(event) => setJob(event.target.value)}
            onKeyDown={(event) => {
              if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return
              event.preventDefault()
              event.currentTarget.form?.requestSubmit()
            }}
            className={cn(field, "block field-sizing-content max-h-[40dvh] min-h-24 resize-none py-(--s3)")} />
          {tried && !job.trim() && <FieldError className="pt-(--s1)">Say what it should do.</FieldError>}
          <div className="flex flex-col items-start pt-(--s2)">
            {EXAMPLES.map((example) => (
              <button key={example} type="button" className={cn(quiet, "text-start")} onClick={() => { setJob(example); input.current?.focus() }}>{example}</button>
            ))}
          </div>
        </div>
        <button type="submit" className={cn(primary, "self-start")}>Create</button>
      </form>
    </div>
  )
}

export function AgentBuilder({ id }: { id: string }) {
  const { agents, allAgents, isPending } = useCrewAgents()
  const saved = allAgents.find((agent) => agent.id === id)
  if (!saved && isPending) return <RowSkeleton lines={2} className={pane} />
  if (!saved) return <p className={pane}>No such agent</p>
  return <AgentBuilderForm key={saved.id} saved={saved} agents={agents} />
}

function AgentBuilderForm({ saved, agents }: { saved: CrewAgent; agents: CrewAgent[] }) {
  const [draft, setDraft] = useState<CrewAgent>(saved)
  const [tried, setTried] = useState(false)
  const machines = useMachines()
  const identity = useQuery(identityQuery).data
  const navigate = useNavigate()
  const updateAgent = useUpdateAgent()
  const deleteAgent = useDeleteAgent()
  const clash = overlap(draft, agents)
  const projectQueries = useMachineQueries(projectsQuery)
  const projectRows = Object.fromEntries(machines.map((machine) => [machine.id, projectQueries.byMachine[machine.id]?.data]))
  const mergedProjects = mergeProjects(machines, projectRows)
  const nodeIdOf = (machineId: string) => (machineId === LOCAL && identity ? identity.node.id : machineId)
  const machineLabel = (nodeId: string) => {
    if (identity && (nodeId === LOCAL || nodeId === identity.node.id)) return identity.node.name
    return machines.find((machine) => machine.id === nodeId)?.name ?? nodeId
  }
  const machineOptions = machines.map((machine) => ({ id: nodeIdOf(machine.id), name: machine.name }))
  const projectName = (key: string) => mergedProjects.find((p) => p.key === key)?.name ?? projectLabel(key)
  const look = generate(draft.seed, draft.traits)
  // The preset sharing most of the character's traits.
  const nearest = (presets: Record<string, Traits>) => {
    const score = (key: string) => {
      const entries = Object.entries(presets[key]!)
      return entries.reduce((sum, [name, value]) => {
        const own = look[name as keyof typeof look]
        return sum + (typeof value === "number" && typeof own === "number" ? 1 - Math.min(1, Math.abs(own - value)) : Number(own === value))
      }, 0) / entries.length
    }
    return Object.keys(presets).reduce((best, key) => (score(key) > score(best) ? key : best))
  }
  const set = (patch: Partial<CrewAgent>) => setDraft((current) => ({ ...current, ...patch }))
  const trait = (patch: Traits) => setDraft((current) => ({ ...current, traits: { ...current.traits, ...patch } }))

  function onSubmit(event: React.FormEvent) {
    event.preventDefault()
    const name = draft.name.trim()
    const job = draft.job.trim()
    if (!name || !job) return setTried(true)
    const handles = draft.handles.map((line) => line.trim()).filter(Boolean).slice(0, 5)
    const payload = {
      name,
      seed: draft.seed,
      traits: draft.traits,
      instructions: draft.instructions,
      job,
      handles,
      hands_off: draft.hands_off,
      done_when: draft.done_when,
      builds: draft.builds,
      builds_max: draft.builds_max,
      projects: draft.projects,
      exclude_projects: draft.exclude_projects,
      exclude_machines: draft.exclude_machines,
      connectors: [],
    }
    updateAgent.mutate({ id: saved.id, patch: { ...payload, rev: saved.rev } })
    void navigate({ to: "/agents/crew/$id", params: { id: saved.id } })
  }

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form noValidate aria-label={saved.name} className={cn(pane, "gap-(--s5)")} onSubmit={onSubmit}>
        <div className="flex flex-col items-start gap-(--s2)">
          <Link to="/agents/crew/$id" params={{ id: saved.id }} data-ui="toolbar.back" className={word}>‹ {saved.name}</Link>
          <h1 tabIndex={-1} className={hero}>{saved.name}</h1>
        </div>
        <div className="flex flex-col gap-(--s2)">
          <Row label="Name">
            <input aria-label="Name" aria-invalid={(tried && !draft.name.trim()) || undefined} maxLength={18} value={draft.name}
              onChange={(event) => set({ name: event.target.value })} className={cn(field, "h-(--ctl)")} />
            {tried && !draft.name.trim() && <FieldError className="pt-(--s1)">Give the agent a name.</FieldError>}
          </Row>
          <Row label="Job">
            <textarea aria-label="Job" aria-invalid={(tried && !draft.job.trim()) || undefined} rows={1} value={draft.job}
              onChange={(event) => set({ job: event.target.value })} className={cn(field, "block field-sizing-content resize-none py-(--s2)")} />
            {tried && !draft.job.trim() && <FieldError className="pt-(--s1)">Give the agent a job.</FieldError>}
            {clash && <p role="status" className="pt-(--s1) text-(length:--t-meta)">Overlaps {clash.name}: “{clash.line}”</p>}
          </Row>
          <Row label="Instructions">
            <textarea aria-label="Instructions" value={draft.instructions} placeholder="Sent ahead of the first message"
              onChange={(event) => set({ instructions: event.target.value })} className={cn(field, "block h-24 resize-none py-(--s3)")} />
          </Row>
        </div>
        <div className="flex items-center gap-(--s6) pt-(--s4)">
          <Crew seed={draft.seed} traits={draft.traits} size={120} label={draft.name || saved.name} />
          <div className="flex min-w-0 flex-1 flex-col items-start">
            <button type="button" onClick={() => set({ seed: randomSeed(), traits: {} })} className={word}>Shuffle</button>
            <Choose label="Body" value={nearest(BODY)} options={words(Object.keys(BODY))} onPick={(key) => trait(BODY[key as keyof typeof BODY])} />
            <Choose label="Eyes" value={nearest(EYES)} options={words(Object.keys(EYES))} onPick={(key) => trait(EYES[key as keyof typeof EYES])} />
            <Choose label="Mouth" value={look.mouth} options={words(MOUTHS)} onPick={(mouth) => trait({ mouth: mouth as (typeof MOUTHS)[number] })} />
          </div>
        </div>
        <details>
          <summary className={cn(word, "list-none [&::-webkit-details-marker]:hidden")}>More</summary>
          <div className="flex flex-col gap-(--s2) pt-(--s2)">
            <Choose label="Builds" value={draft.builds} options={BUILDS}
              onPick={(builds) => set({ builds: builds as BuildsPolicy })} />
            {draft.builds !== "never" && (
              <Choose label="At a time" value={String(draft.builds_max)} options={["1", "2", "3", "4"].map((value) => ({ value, label: value }))}
                onPick={(value) => set({ builds_max: Number(value) })} />
            )}
            <Row label="Build scope">
              {draft.projects.length === 0 && <p className="flex min-h-(--ctl) items-center text-(length:--t-body)">All projects and machines</p>}
              {draft.projects.map((entry) => (
                <Scope key={entry.project_key} remove={`Remove ${projectName(entry.project_key)}`}
                  onRemove={() => set({ projects: draft.projects.filter((p) => p !== entry) })}>
                  Only {projectName(entry.project_key)}{entry.machines.length > 0 && <span className="text-(--text2)"> on {entry.machines.map(machineLabel).join(", ")}</span>}
                </Scope>
              ))}
              {draft.exclude_projects.map((key) => (
                <Scope key={key} remove={`Remove exclusion ${projectName(key)}`} onRemove={() => set({ exclude_projects: draft.exclude_projects.filter((p) => p !== key) })}>
                  Excluding {projectName(key)}
                </Scope>
              ))}
              {draft.exclude_machines.map((nodeId) => (
                <Scope key={nodeId} remove={`Remove exclusion ${machineLabel(nodeId)}`} onRemove={() => set({ exclude_machines: draft.exclude_machines.filter((m) => m !== nodeId) })}>
                  Excluding {machineLabel(nodeId)}
                </Scope>
              ))}
              <div className="flex flex-wrap gap-x-(--s5)">
                <Picker label="Exclude a project" className={cn(pick, "min-h-(--ctl)")} value="Exclude a project"
                  items={mergedProjects.filter((project) => !draft.exclude_projects.includes(project.key)).map((project) => ({ value: project.key, label: project.name }))}
                  onPick={(key) => set({ exclude_projects: [...draft.exclude_projects, key] })} />
                <Picker label="Exclude a machine" className={cn(pick, "min-h-(--ctl)")} value="Exclude a machine"
                  items={machineOptions.filter((machine) => !draft.exclude_machines.includes(machine.id)).map((machine) => ({ value: machine.id, label: machine.name }))}
                  onPick={(nodeId) => set({ exclude_machines: [...draft.exclude_machines, nodeId] })} />
              </div>
            </Row>
            <Row label="Handles">
              <textarea aria-label="Handles" rows={3} value={draft.handles.join("\n")} placeholder="One per line, 2 to 5"
                onChange={(event) => set({ handles: event.target.value.split("\n").slice(0, 5) })} className={cn(field, "block field-sizing-content resize-none py-(--s2)")} />
            </Row>
            <Row label="Hands off">
              <input aria-label="Hands off" value={draft.hands_off} onChange={(event) => set({ hands_off: event.target.value })} className={cn(field, "h-(--ctl)")} />
            </Row>
            <Row label="Done when">
              <input aria-label="Done when" value={draft.done_when} onChange={(event) => set({ done_when: event.target.value })} className={cn(field, "h-(--ctl)")} />
            </Row>
          </div>
        </details>
        <div className="flex items-center gap-(--s5)">
          <button type="submit" className={primary}>Save</button>
          <Link to="/agents/crew" className={quiet}>Cancel</Link>
        </div>
        {saved && (
          <button type="button" className={cn(quiet, "self-start")} onClick={() => { deleteAgent.mutate(saved.id); void navigate({ to: "/agents/crew" }) }}>
            Delete agent
          </button>
        )}
      </form>
    </div>
  )
}
