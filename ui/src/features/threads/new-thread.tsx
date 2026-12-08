import { useNavigate } from "@tanstack/react-router"
import { useRef, useState } from "react"
import { RowSkeleton } from "@/components/kit/feedback"
import { applyHint, moveHint, type ComposerHint } from "@/features/conversation/composer-hints"
import { ComposerHintsMenu } from "@/features/conversation/composer-hints-menu"
import { crewErrorText, useCrewAgents } from "@/features/crew/queries"
import { hero, pane, pick, primary } from "@/features/sessions/galley"
import { Picker } from "@/features/sessions/picker"
import { traceOf } from "@/lib/api"
import { newIntentID } from "@/lib/intent"
import { cn } from "@/lib/utils"
import { mentioned, mentionHints } from "./context"
import { Face } from "./faces"
import { readThreadDraft, saveProvisionalThread, writeThreadDraft } from "./queries"

export function NewThread({ first: wanted }: { first?: string }) {
  const agentsQuery = useCrewAgents()
  const { agents } = agentsQuery
  const navigate = useNavigate()
  const [selection, setPicked] = useState<string[]>()
  const [text, setText] = useState(() => readThreadDraft("new"))
  const [tried, setTried] = useState(false)
  const picked = selection ?? (wanted && agents.some((agent) => agent.id === wanted) ? [wanted] : agents.slice(0, 1).map((agent) => agent.id))
  const changeText = (value: string) => {
    setText(value)
    writeThreadDraft("new", value)
  }
  const [to, setTo] = useState("")
  const [caret, setCaret] = useState(0)
  const [hint, setHint] = useState(0)
  const [closed, setClosed] = useState(false)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const members = picked.map((id) => agents.find((row) => row.id === id)).filter((row) => row !== undefined)
  const named = mentioned(text, members)
  const recipient = named[0] ?? (picked.includes(to) ? to : picked[0])
  const hints = closed ? [] : mentionHints(text.slice(0, caret), members.map((agent) => agent.name))
  const active = Math.min(hint, Math.max(hints.length - 1, 0))
  const pickHint = (chosen: ComposerHint) => {
    const head = applyHint(text.slice(0, caret), chosen)
    changeText(head + text.slice(caret).replace(/^ /, ""))
    setCaret(head.length)
    requestAnimationFrame(() => inputRef.current?.setSelectionRange(head.length, head.length))
  }
  const missing = !text.trim() ? "Write a message first." : !picked.length && !agentsQuery.isPending ? "Choose an agent first." : ""
  const choice = (id: string) => {
    const agent = agents.find((row) => row.id === id)
    return { value: id, label: agent?.name ?? id, detail: agent?.job, icon: agent ? <Face agent={agent} size={20} /> : undefined }
  }
  const rest = agents.filter((agent) => !picked.includes(agent.id)).map((agent) => agent.id)

  function onSubmit(event: React.FormEvent) {
    event.preventDefault()
    const first = text.trim()
    const lead = picked[0] ?? ""
    if (missing) return setTried(true)
    const id = "pending-" + newIntentID()
    const targetIds = named.length ? named : recipient ? [recipient] : undefined
    saveProvisionalThread(id, { title: first.split("\n")[0]!.slice(0, 48), agents: picked, lead, wanted }, { id: newIntentID(), text: first, to: targetIds })
    writeThreadDraft("new", "")
    void navigate({ to: "/agents/t/$threadId", params: { threadId: id } })
  }

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form aria-label="New thread" className={cn(pane, "gap-(--s6)")} onSubmit={onSubmit}>
        <h1 className={hero}>New thread</h1>
        <p className="flex flex-wrap items-baseline gap-x-(--s4) text-[20px] leading-[1.7] tracking-[-0.015em] text-(--text2)">
          With
          {picked.map((id) => (
            <span key={id} className="inline-flex items-baseline gap-(--s3) font-[650] text-(--text)">
              {choice(id).label}
              <button type="button" aria-label={`Remove ${choice(id).label}`} className="cursor-pointer px-(--s2) hover:bg-(--press)" onClick={() => setPicked(picked.filter((row) => row !== id))}>×</button>
            </span>
          ))}
          {rest.length > 0 && <Picker label="Add agent" className={pick} value="add" items={rest.map(choice)} onPick={(next) => setPicked([...picked, next])} />}
        </p>
        {agentsQuery.isPending && <RowSkeleton />}
        {!agentsQuery.data && agentsQuery.error && (
          <p role="alert">Couldn't load agents: {crewErrorText(agentsQuery.error)}{traceOf(agentsQuery.error) && <> · <code>{traceOf(agentsQuery.error)}</code></>} <button type="button" className={pick} onClick={() => void agentsQuery.refetch()}>Retry</button></p>
        )}
        <div className="flex flex-col">
          <div className="relative border-b-2 border-(--edge) bg-(--surface) focus-within:shadow-[0_1px_0_var(--ring)]">
            <ComposerHintsMenu id="new-thread-hints" placement="below" title="Agents" hints={hints} activeIndex={active} onPick={pickHint} />
            <textarea ref={inputRef} autoFocus aria-label="First message" placeholder="Message" rows={3} value={text}
              aria-controls={hints.length ? "new-thread-hints" : undefined}
              aria-activedescendant={hints.length ? `new-thread-hints-${active}` : undefined}
              onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
              onChange={(event) => { changeText(event.currentTarget.value); setCaret(event.currentTarget.selectionStart); setHint(0); setClosed(false) }}
              onKeyDown={(event) => {
                if (hints.length && !event.nativeEvent.isComposing) {
                  const move = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
                  if (move || event.key === "Tab" || (event.key === "Enter" && !event.shiftKey) || event.key === "Escape") {
                    event.preventDefault()
                    if (move) setHint(moveHint(active, move, hints.length))
                    else if (event.key === "Escape") setClosed(true)
                    else pickHint(hints[active]!)
                    return
                  }
                }
                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault()
                  event.currentTarget.form?.requestSubmit()
                }
              }}
              className="block field-sizing-content max-h-[40dvh] min-h-[118px] w-full resize-none bg-transparent p-(--s4) text-(length:--t-chat) outline-none placeholder:text-(--text2)" />
          </div>
          <div className="flex items-center gap-(--s6) pt-(--s3)">
            {recipient && (
              <span className="me-auto flex items-center gap-(--s2) text-(length:--t-small)">To
                {members.length > 1 && !named.length
                  ? <Picker label="To" className={pick} value={choice(recipient).label} current={recipient} items={picked.map(choice)} onPick={setTo} />
                  : <span>{(named.length ? named : [recipient]).map((id) => choice(id).label).join(", ")}</span>}
              </span>
            )}
            <button type="submit" aria-disabled={Boolean(missing)} className={primary}>Start</button>
          </div>
          {tried && missing && <p role="status" className="pt-(--s2) text-end text-(length:--t-meta) text-(--text2)">{missing}</p>}
        </div>
      </form>
    </div>
  )
}
