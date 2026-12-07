import { useState, type ReactNode } from "react"
import { Link, useNavigate } from "@tanstack/react-router"
import { FieldError } from "@/components/kit/forms"
import { useMachineQueries, useMachines } from "@/features/machines/queries"
import { hero, meta, pane, pick, primary, quiet, word } from "@/features/sessions/galley"
import { Picker } from "@/features/sessions/picker"
import { projectsQuery } from "@/features/sessions/queries"
import { basename, harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { BODY, EYES, MOUTHS, generate, type Traits } from "./generator"
import { CONNECTORS, MASCOTS, overlap, removeAgent, saveAgent, useCrew, type CrewAgent } from "./store"

const MODELS: Record<string, string[]> = {
  claude: ["Opus 5.5", "Sonnet 5.5", "Haiku 5.5"],
  codex: ["GPT-6.2 Sol", "GPT-6.2 Astra"],
}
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

const BUILDS = [{ value: "never", label: "Never builds" }, { value: "ask", label: "Asks before starting a build" }, { value: "auto", label: "Starts builds on its own" }]
const words = (values: readonly string[]) => values.map((value) => ({ value, label: title(value) }))

export function AgentBuilder({ id }: { id?: string }) {
  const { agents } = useCrew()
  const saved = agents.find((agent) => agent.id === id)
  const [draft, setDraft] = useState<CrewAgent>(() => saved ?? {
    id: "", name: "", seed: randomSeed(), traits: {}, harness: "claude", model: "Opus 5.5", instructions: "",
    job: "", brings: [], passes: "", done: "", projects: [], builds: "ask", max: 1, connectors: [], budget: 40, used: 0,
  })
  const [tried, setTried] = useState(false)
  const machines = useMachines().map((machine) => machine.name)
  const clash = overlap(draft, agents)
  const navigate = useNavigate()
  const projects = Object.values(useMachineQueries(projectsQuery).byMachine).flatMap((query) => query?.data ?? []).map((row) => basename(row.directory))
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
  const models = MODELS[draft.harness]

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form noValidate aria-label={saved ? saved.name : "New agent"} className={cn(pane, "gap-(--s5)")}
        onSubmit={(event) => {
          event.preventDefault()
          const name = draft.name.trim()
          const job = draft.job.trim()
          if (!name || !job) return setTried(true)
          const brings = draft.brings.map((line) => line.trim()).filter(Boolean).slice(0, 5)
          const agent = { ...draft, name, job, brings, id: draft.id || `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-${draft.seed}` }
          saveAgent(agent)
          if (saved) void navigate({ to: "/agents/crew/$id", params: { id: agent.id } })
          else void navigate({ to: "/agents/crew", search: { saved: agent.id } })
        }}>
        <div className="flex flex-col items-start gap-(--s2)">
          {saved ? <Link to="/agents/crew/$id" params={{ id: saved.id }} data-ui="toolbar.back" className={word}>‹ {saved.name}</Link>
            : <Link to="/agents/crew" data-ui="toolbar.back" className={word}>‹ Crew</Link>}
          <h1 tabIndex={-1} className={hero}>{saved ? saved.name : "New agent"}</h1>
        </div>
        <div className="flex flex-col gap-(--s2)">
          <Row label="Name">
            <input autoFocus={!saved} aria-label="Name" aria-invalid={(tried && !draft.name.trim()) || undefined} maxLength={18} value={draft.name}
              onChange={(event) => set({ name: event.target.value })} className={cn(field, "h-(--ctl)")} />
            {tried && !draft.name.trim() && <FieldError className="pt-(--s1)">Give the agent a name.</FieldError>}
          </Row>
          <Row label="Job">
            <input aria-label="Job" aria-invalid={(tried && !draft.job.trim()) || undefined} maxLength={80} value={draft.job} placeholder="One sentence"
              onChange={(event) => set({ job: event.target.value })} className={cn(field, "h-(--ctl)")} />
            {tried && !draft.job.trim() && <FieldError className="pt-(--s1)">Give the agent a job.</FieldError>}
            {clash && <p role="status" className="pt-(--s1) text-(length:--t-meta)">Overlaps {clash.name}: “{clash.line}”</p>}
          </Row>
          <Row label="Handles">
            <textarea aria-label="Handles" rows={3} value={draft.brings.join("\n")} placeholder="One per line, 2 to 5"
              onChange={(event) => set({ brings: event.target.value.split("\n").slice(0, 5) })} className={cn(field, "block field-sizing-content resize-none py-(--s2)")} />
          </Row>
          <Choose label="Coding agent" value={draft.harness} options={Object.keys(MASCOTS).map((value) => ({ value, label: harnessName(value) }))}
            onPick={(harness) => set({ harness, model: MODELS[harness]?.[0] ?? "" })} />
          {models && <Choose label="Model" value={draft.model} options={models.map((value) => ({ value, label: value }))} onPick={(model) => set({ model })} />}
        </div>
        <details>
          <summary className={cn(word, "list-none [&::-webkit-details-marker]:hidden")}>More</summary>
          <div className="flex flex-col gap-(--s2) pt-(--s2)">
          <Row label="Hands off">
            <input aria-label="Hands off" value={draft.passes} onChange={(event) => set({ passes: event.target.value })} className={cn(field, "h-(--ctl)")} />
          </Row>
          <Row label="Done when">
            <input aria-label="Done when" value={draft.done} onChange={(event) => set({ done: event.target.value })} className={cn(field, "h-(--ctl)")} />
          </Row>
          <Choose label="Builds" value={draft.builds} options={BUILDS}
            onPick={(builds) => set({ builds: builds as CrewAgent["builds"] })} />
          {draft.builds !== "never" && <Choose label="At a time" value={String(draft.max)} options={["1", "2", "3", "4"].map((value) => ({ value, label: value }))} onPick={(max) => set({ max: Number(max) })} />}
          <Row label="Projects">
            {draft.projects.map((entry) => (
              <div key={entry.name} className="flex min-h-(--ctl) flex-wrap items-center gap-x-(--s3) text-(length:--t-body)">
                {entry.name} <span className="text-(--text2)">on</span>
                <Picker label={`Machines for ${entry.name}`} className={pick} value={entry.machines.join(", ") || "no machine"}
                  items={machines.map((name) => ({ value: name, label: name, detail: entry.machines.includes(name) ? "on" : undefined }))}
                  onPick={(name) => set({ projects: draft.projects.map((p) => p !== entry ? p : { ...p, machines: p.machines.includes(name) ? p.machines.filter((m) => m !== name) : [...p.machines, name] }) })} />
                <button type="button" aria-label={`Remove ${entry.name}`} className="min-h-(--ctl) cursor-pointer px-(--s3) hover:bg-(--press)" onClick={() => set({ projects: draft.projects.filter((p) => p !== entry) })}>×</button>
              </div>
            ))}
            <Picker label="Add project" className={cn(pick, "min-h-(--ctl)")} value="add"
              items={[...new Set(projects)].filter((name) => !draft.projects.some((p) => p.name === name)).map((name) => ({ value: name, label: name }))}
              onPick={(name) => set({ projects: [...draft.projects, { name, machines: machines.slice(0, 1) }] })} />
          </Row>
          <Row label="Connectors">
            <Picker label="Connectors" className={cn(pick, "min-h-(--ctl)")} value={draft.connectors.join(", ") || "none"}
              items={CONNECTORS.map((name) => ({ value: name, label: name, detail: draft.connectors.includes(name) ? "on" : undefined }))}
              onPick={(name) => set({ connectors: draft.connectors.includes(name) ? draft.connectors.filter((c) => c !== name) : [...draft.connectors, name] })} />
          </Row>
          <Row label="Daily budget">
            <span className="flex items-center gap-(--s3) text-(length:--t-body)">
              <input type="number" min={1} aria-label="Daily budget in replies" value={draft.budget} onChange={(event) => set({ budget: Math.max(1, event.target.valueAsNumber || 1) })} className={cn(field, "h-(--ctl) w-20!")} />
              replies {draft.used > 0 && <span className={meta}>{draft.used} used today</span>}
            </span>
          </Row>
          <Row label="Instructions">
            <textarea aria-label="Instructions" value={draft.instructions} placeholder="Sent ahead of the first message"
              onChange={(event) => set({ instructions: event.target.value })} className={cn(field, "block h-24 resize-none py-(--s3)")} />
          </Row>
        <div className="flex items-center gap-(--s6) pt-(--s4)">
          <Crew seed={draft.seed} traits={draft.traits} harness={draft.harness} size={120} label={draft.name || "New agent"} />
          <div className="flex min-w-0 flex-1 flex-col items-start">
            <button type="button" onClick={() => set({ seed: randomSeed(), traits: {} })} className={word}>Shuffle</button>
            <Choose label="Body" value={nearest(BODY)} options={words(Object.keys(BODY))} onPick={(key) => trait(BODY[key as keyof typeof BODY])} />
            <Choose label="Eyes" value={nearest(EYES)} options={words(Object.keys(EYES))} onPick={(key) => trait(EYES[key as keyof typeof EYES])} />
            <Choose label="Mouth" value={look.mouth} options={words(MOUTHS)} onPick={(mouth) => trait({ mouth: mouth as (typeof MOUTHS)[number] })} />
          </div>
        </div>
          </div>
        </details>
        <div className="flex items-center gap-(--s5)">
          <button type="submit" className={primary}>Save</button>
          <Link to="/agents/crew" className={quiet}>Cancel</Link>
        </div>
        {saved && <button type="button" className={cn(quiet, "self-start")} onClick={() => { removeAgent(saved.id); void navigate({ to: "/agents/crew" }) }}>Delete agent</button>}
      </form>
    </div>
  )
}
