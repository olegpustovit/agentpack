import { useState, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { Crew, type CrewState } from "@/features/crew/crew"
import { CREW } from "@/features/crew/squish"
import { MASCOTS } from "@/features/crew/generator"
import { harnessName } from "@/lib/format"

const meta = "text-(length:--t-meta) text-(--text2)"
const strong = "font-[650]"
const wordButton = "min-h-(--ctl) cursor-pointer font-[650] hover:underline underline-offset-4"

// Pip, drawn by the crew's own component, so the specimen cannot drift from the app.
function Character({ state }: { state: CrewState }) {
  return (
    <figure className="flex flex-col items-center gap-(--s4)">
      <Crew seed={CREW[0]!.seed} traits={CREW[0]!} harness="claude" state={state} size={72} label={state} />
      <figcaption className={meta}>{state}</figcaption>
    </figure>
  )
}

const STATES: CrewState[] = ["idle", "working", "needs", "done", "asleep"]

type Motion = { id: string; name: string; tokens: string; when: string; why: string; stage: ReactNode }

const motions: Motion[] = [
  { id: "pane", name: "Pane enter", tokens: "200ms · up 8px · fade", when: "New chat or a project replaces the work column.", why: "Says the right side is a different page.",
    stage: <div data-motion="pane"><p className="text-(length:--t-hero) font-bold tracking-[-0.03em]">New chat</p><p className={meta}>In alpha on build server with Claude</p></div> },
  { id: "continuum", name: "List to chat", tokens: "200ms · from the list, 8px · fade", when: "A row is opened; only the title moves.", why: "Ties the title to the row you pressed.",
    stage: <div className="flex gap-(--margin)">
      <div className="w-40 shrink-0 border-l-[3px] border-(--text) pl-(--s5)"><p className={strong}>Fix reattach replay</p><p className={meta}>2h · alpha</p></div>
      <div className="min-w-0"><p data-motion="continuum" className="text-(length:--t-head) font-[650]">Fix reattach replay</p><p className={meta}>The transcript stays still.</p></div>
    </div> },
  { id: "send", name: "Send", tokens: "200ms · up 8px · fade", when: "Your new message joins the transcript. Never for history.", why: "Confirms where the words went.",
    stage: <div className="w-full max-w-sm"><p className={meta}>Replay is fixed in the worker.</p><p className="m-send my-(--s4) border-l-[3px] border-(--text) pl-(--s5) font-[650]">Add a test for it</p><div className="bg-(--surface) p-(--s5) text-(--text2)">Message</div></div> },
  { id: "request", name: "Request slab", tokens: "320ms · up 8px · fade", when: "An agent asks permission or a question.", why: "The slowest arrival, so it reads as new and yours.",
    stage: <div data-motion="request" className="slab w-full max-w-sm p-(--s6)"><p className="text-(length:--t-head) font-[650]">Allow this command?</p><code>go test ./internal/network</code><p className="mt-(--s5) font-[650]">Deny · Allow once</p></div> },
  { id: "needs", name: "Needs-you bar", tokens: "320ms · in from the edge, 6px", when: "A chat in the list starts waiting for you.", why: "Catches the eye without moving the row.",
    stage: <div className="relative w-56 overflow-hidden py-(--s2) pl-(--margin)"><span data-motion="needs" className="absolute inset-y-1 left-0 w-1.5 bg-(--signal)" /><p className={strong}>Rename lock fields</p><p className={meta}>needs you · alpha</p></div> },
  { id: "picker", name: "Picker open", tokens: "120ms · 4px out of the word · fade", when: "A word opens its list (picker, menu, popover).", why: "Shows which word the list belongs to.",
    stage: <div><p>In <strong>alpha</strong> with <strong>Claude</strong></p><div data-motion="picker" className="mt-(--s2) ml-5 w-40 bg-(--bg) py-(--s2) shadow-[0_0_0_2px_var(--text)]">{["alpha", "artifacts", "deck"].map((name, index) => <p key={name} className={`px-(--s6) py-(--s2) ${index ? "" : strong}`}>{name}</p>)}</div></div> },
  { id: "page", name: "Chats and System", tokens: "200ms · up 8px · fade", when: "The view changes. Nothing moves inside a view.", why: "The whole window changed, so the whole window enters.",
    stage: <div data-motion="page" className="flex gap-(--margin)"><div className="w-28"><p className={strong}>Usage</p><p className="text-(--text2)">Machines</p><p className="text-(--text2)">Settings</p></div><p className="text-(length:--t-hero) font-bold tracking-[-0.03em]">System</p></div> },
  { id: "progress", name: "Progress line", tokens: "1.2s loop · 2px · appears after 400ms", when: "A wait longer than 400ms, and a working turn.", why: "The only sign that something is still happening.",
    stage: <div className="w-full max-w-sm"><p className={meta}>Opening chat</p><span aria-hidden className="progress-line mt-(--s4)" /></div> },
  { id: "characters", name: "Character states", tokens: "working kneads 550ms · idle breathes 2.8s above 48px · needs, done and asleep hold their face", when: "An agent's avatar mirrors its chat. In lists only a working one moves.", why: "State at a glance, with no extra icon.",
    stage: <div className="flex flex-col gap-(--s4)">
      <div className="flex flex-wrap items-end gap-(--margin)">{STATES.map((state) => <Character key={state} state={state} />)}</div>
      {Object.entries(MASCOTS).map(([id, look]) => <div key={id} className="flex flex-wrap items-center gap-(--margin)">{STATES.map((state) => <Crew key={state} seed={look.seed} traits={look.traits} harness={id} state={state} size={48} label={`${harnessName(id)}, ${state}`} />)}</div>)}
    </div> },
]

function Specimen({ motion }: { motion: Motion }) {
  const [run, setRun] = useState(0)
  return (
    <section id={motion.id} aria-labelledby={`${motion.id}-name`} className="grid gap-(--s6) py-(--s8) min-[761px]:grid-cols-[300px_minmax(0,1fr)]">
      <div>
        <h2 id={`${motion.id}-name`}>{motion.name}</h2>
        <p>{motion.why}</p>
        <p className={meta}>{motion.when}</p>
        <p className={meta}>{motion.tokens}</p>
        <button type="button" className={wordButton} aria-label={`Replay ${motion.name}`} onClick={() => setRun(run + 1)}>Replay</button>
      </div>
      <div key={run} data-stage className="flex min-h-28 items-center overflow-hidden p-(--s4)">{motion.stage}</div>
    </section>
  )
}

export function MotionPage() {
  return (
    <div className="h-full overflow-y-auto px-(--margin) py-(--s8)">
      <div className="mx-auto max-w-[60rem]">
        <Link to="/sessions" className={wordButton}>‹ Build</Link>
        <h1 className="text-(length:--t-hero) font-bold tracking-[-0.03em]">Motion</h1>
        <p className="max-w-(--measure)">Motion says where something came from or that it changed. 120, 200 or 320ms, one curve, at most 8px, never on hover. Reduced motion turns all of it off.</p>
        {motions.map((motion) => <Specimen key={motion.id} motion={motion} />)}
      </div>
    </div>
  )
}
