import { useState, type ReactNode } from "react"
import { Link, useNavigate } from "@tanstack/react-router"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew, type CrewState } from "./crew"
import { BODY, COLORS, EYES, MOTIONS, MOUTHS, generate, type Traits } from "./generator"
import { MASCOTS, removeAgent, saveAgent, useCrew, type CrewAgent } from "./store"

const MODELS: Record<string, string[]> = {
  claude: ["Opus 5.5", "Sonnet 5.5", "Haiku 5.5"],
  codex: ["GPT-6.2 Sol", "GPT-6.2 Astra"],
}
const STATES: Record<CrewState, string> = { idle: "Idle", working: "Working", needs: "Needs you", done: "Done", asleep: "Asleep" }
const randomSeed = () => (Math.random() * 1e6) | 0
const title = (value: string) => value[0]!.toUpperCase() + value.slice(1)

const field = "h-(--ctl) w-full min-w-0 border-b-2 border-(--edge) bg-transparent text-(length:--t-body) outline-none placeholder:text-(--text2) focus:border-(--ring)"
const row = "grid grid-cols-[120px_minmax(0,1fr)] items-baseline gap-(--s3) max-[760px]:grid-cols-1 max-[760px]:gap-0"
const quiet = "inline-flex h-(--ctl) cursor-pointer items-center text-(length:--t-body) text-(--text2) underline-offset-4 hover:text-(--text) hover:underline aria-pressed:font-[650] aria-pressed:text-(--text)"

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className={row}><span className="text-(length:--t-meta) text-(--text2)">{label}</span>{children}</label>
}

function Words<T extends string>({ label, options, value, onPick }: { label: string; options: readonly T[]; value: T; onPick: (value: T) => void }) {
  return (
    <div role="group" aria-label={label} className={row}>
      <span className="text-(length:--t-meta) text-(--text2)">{label}</span>
      <div className="flex flex-wrap gap-x-(--s3)">
        {options.map((option) => <button key={option} type="button" aria-pressed={option === value} onClick={() => onPick(option)} className={quiet}>{title(option)}</button>)}
      </div>
    </div>
  )
}

export function AgentBuilder({ id }: { id?: string }) {
  const { agents } = useCrew()
  const saved = agents.find((agent) => agent.id === id)
  const [draft, setDraft] = useState<CrewAgent>(() => saved ?? { id: "", name: "", seed: randomSeed(), traits: {}, harness: "claude", model: "Opus 5.5", instructions: "", project: "" })
  const [state, setState] = useState<CrewState>("idle")
  const navigate = useNavigate()
  const look = generate(draft.seed, draft.traits)
  // The preset whose every trait the character already has, if any.
  const matching = <K extends string>(presets: Record<K, object>) =>
    (Object.keys(presets) as K[]).find((key) => Object.entries(presets[key]).every(([name, value]) => look[name as keyof typeof look] === value)) ?? ("" as K)
  const set = (patch: Partial<CrewAgent>) => setDraft((current) => ({ ...current, ...patch }))
  const trait = (patch: Traits) => setDraft((current) => ({ ...current, traits: { ...current.traits, ...patch } }))
  const models = MODELS[draft.harness]

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form aria-label={saved ? saved.name : "New agent"} className="flex w-full max-w-[1040px] flex-col gap-(--s5) p-(--margin)"
        onSubmit={(event) => {
          event.preventDefault()
          const name = draft.name.trim()
          if (!name) return
          saveAgent({ ...draft, name, id: draft.id || `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-${draft.seed}` })
          void navigate({ to: "/sessions" })
        }}>
        <h1 className="text-(length:--t-hero) leading-none font-bold tracking-[-.03em] wrap-anywhere">{saved ? saved.name : "New agent"}</h1>
        <div className="grid grid-cols-[minmax(0,320px)_minmax(0,1fr)] items-start gap-(--s6) max-[900px]:grid-cols-1">
          <div className="flex flex-col items-center gap-(--s3) min-[901px]:sticky min-[901px]:top-0">
            <Crew seed={draft.seed} traits={draft.traits} state={state} size="min(100%, 320px)" label={`${draft.name || "New agent"}, ${STATES[state].toLowerCase()}`} />
            <div role="group" aria-label="Preview state" className="flex flex-wrap justify-center gap-x-(--s3)">
              {(Object.keys(STATES) as CrewState[]).map((key) => <button key={key} type="button" aria-pressed={key === state} onClick={() => setState(key)} className={quiet}>{STATES[key]}</button>)}
            </div>
          </div>
          <div className="flex min-w-0 flex-col gap-(--s3)">
            <Field label="Name"><input required autoFocus={!saved} maxLength={18} value={draft.name} onChange={(event) => set({ name: event.target.value })} className={field} /></Field>
            <Field label="Base agent">
              <select value={draft.harness} onChange={(event) => set({ harness: event.target.value, model: MODELS[event.target.value]?.[0] ?? "" })} className={field}>
                {Object.keys(MASCOTS).map((harness) => <option key={harness} value={harness}>{harnessName(harness)}</option>)}
              </select>
            </Field>
            {models && <Field label="Model">
              <select value={draft.model} onChange={(event) => set({ model: event.target.value })} className={field}>
                {models.map((model) => <option key={model}>{model}</option>)}
              </select>
            </Field>}
            <Field label="Instructions">
              <textarea rows={4} value={draft.instructions} placeholder="Sent ahead of the first message" onChange={(event) => set({ instructions: event.target.value })} className={cn(field, "field-sizing-content h-auto max-h-64 resize-none py-(--s1)")} />
            </Field>
            <Field label="Default project"><input value={draft.project} placeholder="Last used" onChange={(event) => set({ project: event.target.value })} className={field} /></Field>

            <div className="mt-(--s4) flex items-baseline justify-between">
              <h2 className="text-(length:--t-head) font-[650] tracking-[-.015em]">Look</h2>
              <button type="button" onClick={() => set({ seed: randomSeed(), traits: {} })} className={cn(quiet, "font-semibold text-(--text)")}>Shuffle</button>
            </div>
            <div role="group" aria-label="Colour" className={row}>
              <span className="text-(length:--t-meta) text-(--text2)">Colour</span>
              <div className="flex flex-wrap gap-(--s2)">
                {COLORS.map((color) => (
                  <button key={color} type="button" aria-label={title(color)} title={title(color)} aria-pressed={color === draft.traits.color} onClick={() => trait({ color })}
                    style={{ background: `var(--id-${color})` }} className="size-(--ctl) cursor-pointer aria-pressed:shadow-[0_0_0_2px_var(--bg),0_0_0_4px_var(--text)]" />
                ))}
              </div>
            </div>
            <Words label="Body" options={Object.keys(BODY) as (keyof typeof BODY)[]} value={matching(BODY)} onPick={(body) => trait(BODY[body])} />
            <Words label="Eyes" options={Object.keys(EYES) as (keyof typeof EYES)[]} value={matching(EYES)} onPick={(eyes) => trait(EYES[eyes])} />
            <Words label="Mouth" options={MOUTHS} value={look.mouth as (typeof MOUTHS)[number]} onPick={(mouth) => trait({ mouth })} />
            <Words label="Motion" options={Object.keys(MOTIONS) as (keyof typeof MOTIONS)[]} value={matching(MOTIONS)} onPick={(motion) => trait(MOTIONS[motion])} />

            <div className="mt-(--s4) flex items-center gap-(--s5)">
              {draft.name.trim() && <button type="submit" className="inline-flex h-(--ctl) cursor-pointer items-center bg-(--text) px-(--s5) text-(length:--t-body) font-[650] text-(--bg)">Save</button>}
              <Link to="/sessions" className={quiet}>Cancel</Link>
              {saved && <button type="button" className={cn(quiet, "ms-auto")} onClick={() => { removeAgent(saved.id); void navigate({ to: "/sessions" }) }}>Delete agent</button>}
            </div>
          </div>
        </div>
      </form>
    </div>
  )
}
