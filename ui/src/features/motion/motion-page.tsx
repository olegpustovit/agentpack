import { useState, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"

const meta = "text-(length:--t-meta) text-(--text2)"
const strong = "font-[650]"
const wordButton = "min-h-(--ctl) cursor-pointer font-[650] hover:underline underline-offset-4"

// Placeholder body until the crew lane's character lands; it only has to carry the two hooks.
function Character({ state }: { state: "idle" | "working" | "needs" | "done" | "asleep" }) {
  const closed = state === "asleep" || state === "done"
  return (
    <figure data-motion-char={state} className="flex flex-col items-center gap-(--s4)">
      <svg data-char={state} viewBox="0 0 64 64" width="56" height="56" role="img" aria-label={state} className="overflow-visible">
        <g className="char-body">
          <path fill="var(--id-tangerine)" d="M32 8C50 8 60 24 60 40S52 60 32 60 4 56 4 40 14 8 32 8Z" />
          <g className="char-eyes" stroke="#111" strokeWidth="3" fill="#111">
            {closed
              ? <path fill="none" d={state === "done" ? "M16 40q5-6 10 0M38 40q5-6 10 0" : "M16 40h10M38 40h10"} />
              : <><circle cx="21" cy="39" r="4" /><circle cx="43" cy="39" r="4" /></>}
          </g>
        </g>
      </svg>
      <figcaption className={meta}>{state}</figcaption>
    </figure>
  )
}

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
  { id: "characters", name: "Character states", tokens: "breathe 2.8s · bounce 550ms · look up 320ms · done 320ms · asleep still", when: "An agent's avatar mirrors its chat. Only idle and working loop.", why: "State at a glance, with no extra icon.",
    stage: <div className="flex flex-wrap items-end gap-(--margin)">{(["idle", "working", "needs", "done", "asleep"] as const).map((state) => <Character key={state} state={state} />)}</div> },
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
        <Link to="/sessions" className={wordButton}>‹ Chats</Link>
        <h1 className="text-(length:--t-hero) font-bold tracking-[-0.03em]">Motion</h1>
        <p className="max-w-(--measure)">Motion says where something came from or that it changed. 120, 200 or 320ms, one curve, at most 8px, never on hover. Reduced motion turns all of it off.</p>
        {motions.map((motion) => <Specimen key={motion.id} motion={motion} />)}
      </div>
    </div>
  )
}
