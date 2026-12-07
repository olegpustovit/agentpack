import { useState, type ReactNode } from "react"
import { Link, useNavigate } from "@tanstack/react-router"
import { FieldError } from "@/components/kit/forms"
import { useMachineQueries } from "@/features/machines/queries"
import { hero, meta, pane, pick, primary, word } from "@/features/sessions/galley"
import { Picker } from "@/features/sessions/picker"
import { projectsQuery } from "@/features/sessions/queries"
import { basename, harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { BODY, EYES, MOUTHS, generate, type Traits } from "./generator"
import { MASCOTS, removeAgent, saveAgent, useCrew, type CrewAgent } from "./store"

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

const words = (values: readonly string[]) => values.map((value) => ({ value, label: title(value) }))

export function AgentBuilder({ id }: { id?: string }) {
  const { agents } = useCrew()
  const saved = agents.find((agent) => agent.id === id)
  const [draft, setDraft] = useState<CrewAgent>(() => saved ?? { id: "", name: "", seed: randomSeed(), traits: {}, harness: "claude", model: "Opus 5.5", instructions: "", project: "" })
  const [missing, setMissing] = useState(false)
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
          if (!name) return setMissing(true)
          const agent = { ...draft, name, id: draft.id || `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-${draft.seed}` }
          saveAgent(agent)
          void navigate({ to: "/agents/crew", search: { saved: agent.id } })
        }}>
        <div className="flex flex-col items-start gap-(--s2)">
          <Link to="/agents/crew" data-ui="toolbar.back" className={word}>‹ Crew</Link>
          <h1 tabIndex={-1} className={hero}>{saved ? saved.name : "New agent"}</h1>
        </div>
        <div className="flex flex-col gap-(--s2)">
          <Row label="Name">
            <input autoFocus={!saved} aria-label="Name" aria-invalid={missing || undefined} maxLength={18} value={draft.name}
              onChange={(event) => { setMissing(false); set({ name: event.target.value }) }} className={cn(field, "h-(--ctl)")} />
            {missing && <FieldError className="pt-(--s1)">Give the agent a name.</FieldError>}
          </Row>
          <Choose label="Base CLI" value={draft.harness} options={Object.keys(MASCOTS).map((value) => ({ value, label: harnessName(value) }))}
            onPick={(harness) => set({ harness, model: MODELS[harness]?.[0] ?? "" })} />
          {models && <Choose label="Model" value={draft.model} options={models.map((value) => ({ value, label: value }))} onPick={(model) => set({ model })} />}
          <Row label="Instructions">
            <textarea aria-label="Instructions" value={draft.instructions} placeholder="Sent ahead of the first message"
              onChange={(event) => set({ instructions: event.target.value })} className={cn(field, "block h-24 resize-none py-(--s3)")} />
          </Row>
          <Choose label="Default project" value={draft.project}
            options={[{ value: "", label: "Last used" }, ...[...new Set([...projects, ...(draft.project ? [draft.project] : [])])].map((value) => ({ value, label: value }))]}
            onPick={(project) => set({ project })} />
        </div>
        <div className="flex items-center gap-(--s6)">
          <Crew seed={draft.seed} traits={draft.traits} harness={draft.harness} size={120} label={draft.name || "New agent"} />
          <div className="flex min-w-0 flex-1 flex-col items-start">
            <button type="button" onClick={() => set({ seed: randomSeed(), traits: {} })} className={word}>Shuffle</button>
            <Choose label="Body" value={nearest(BODY)} options={words(Object.keys(BODY))} onPick={(key) => trait(BODY[key as keyof typeof BODY])} />
            <Choose label="Eyes" value={nearest(EYES)} options={words(Object.keys(EYES))} onPick={(key) => trait(EYES[key as keyof typeof EYES])} />
            <Choose label="Mouth" value={look.mouth} options={words(MOUTHS)} onPick={(mouth) => trait({ mouth: mouth as (typeof MOUTHS)[number] })} />
          </div>
        </div>
        <div className="flex items-center gap-(--s5)">
          <button type="submit" className={primary}>Save</button>
          <Link to="/agents/crew" className={word}>Cancel</Link>
          {saved && <button type="button" className={cn(word, "ms-auto self-center")} onClick={() => { removeAgent(saved.id); void navigate({ to: "/agents/crew" }) }}>Delete agent</button>}
        </div>
      </form>
    </div>
  )
}
