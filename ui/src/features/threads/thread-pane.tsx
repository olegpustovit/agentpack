import { Link, useNavigate, useSearch } from "@tanstack/react-router"
import { useRef, useState } from "react"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Composer, useComposer, withSending } from "@/features/conversation/composer"
import { RequestDock } from "@/features/conversation/conversation-pane"
import { ThreadView } from "@/features/conversation/thread-view"
import type { ThreadItem, ThreadState } from "@/features/conversation/model"
import { useCrew } from "@/features/crew/store"
import { quiet, value as underlined, word as bold } from "@/features/sessions/galley"
import { StickyHead } from "@/features/shell/column-head"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { projectDirectory } from "@/features/sessions/git"
import { helperCount, sessionLabel, treeSessions } from "@/features/sessions/group"
import { Picker } from "@/features/sessions/picker"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { api, LOCAL } from "@/lib/api"
import { basename, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { mentioned, turns } from "./context"
import { Face, Faces } from "./faces"
import { Inspector } from "./inspector"
import { HandoffRow, SaveRow, UsedRow, WakeRow, type Handoff } from "./rows"
import { asking, buildIds, removeThread, useThreads, type Thread } from "./store"

const by = (item: ThreadItem) => (item.data as { by?: string }).by

// A name line opens each run of one agent's messages; your message or another agent ends the run.
function withAuthors(items: ThreadItem[]): ThreadItem[] {
  let speaker: string | undefined
  return items.flatMap((item) => {
    if (item.kind === "user_message_chunk") speaker = undefined
    if (item.kind !== "agent_message_chunk" || by(item) === speaker) return [item]
    speaker = by(item)
    return [{ kind: "author", data: { by: speaker }, seq: item.seq! - 0.5 }, item]
  })
}

function BuildRow({ id }: { id: string }) {
  const { sessions } = useListedSessions()
  const tree = treeSessions(sessions)
  const session = tree.find((row) => row.id === id)
  if (!session) return null
  const helpers = helperCount(session, tree)
  const state = sessionGlyphState(session)
  const word = state === "needsYou" ? "needs you" : state === "running" ? "working" : "done"
  return (
    <Link to="/sessions/$machine/$sessionId" params={{ machine: session.machine, sessionId: session.id }}
      className="flex min-w-0 flex-col border-l-2 border-(--text) py-(--s1) ps-(--s5) text-(length:--t-small) leading-5 hover:bg-(--press) focus-visible:bg-(--press)">
      <span className={cn("truncate font-[650]", underlined)}>{sessionLabel(session)}</span>
      <span className="truncate text-(length:--t-meta) text-(--text2)">
        Build · <span className={cn(word !== "done" && "font-bold text-(--text)")}>{word}</span>
        {[helpers ? plural(helpers, "helper") : undefined, basename(projectDirectory(session)), session.machineName].filter(Boolean).map((part) => ` · ${part}`)}
      </span>
    </Link>
  )
}

export function ThreadPane({ threadId }: { threadId: string }) {
  const thread = useThreads().find((row) => row.id === threadId)
  return thread ? <Conversation key={thread.id} thread={thread} /> : null
}

function Conversation({ thread }: { thread: Thread }) {
  const agents = useCrew().agents.filter((agent) => thread.agents.includes(agent.id))
  const navigate = useNavigate()
  const phone = useIsPhone()
  const scrollRef = useRef<HTMLDivElement>(null)
  const stickRef = useRef(true)
  const [to, setTo] = useState("")
  const lead = agents[0]
  const { context: open } = useSearch({ strict: false }) as { context?: string }
  const inspect = (context?: string) => void navigate({ to: ".", search: context ? { context } : {}, replace: true })
  const members = agents.filter((agent) => thread.context?.[agent.id])
  // ?context= names a member (its latest turn) or "member@seq" (that turn).
  const replies = turns(thread).filter((turn) => thread.context?.[turn.agent])
  const [openAgent, openSeq] = (open ?? "").split("@")
  const shown = members.find((agent) => agent.id === openAgent)
  const turn = shown && (openSeq ? Number(openSeq) : replies.findLast((row) => row.agent === shown.id)?.seq)
  const held = shown && thread.context?.[shown.id]
  const toggle = () => inspect(shown ? undefined : replies.at(-1)?.agent)
  const name = (id: string) => agents.find((agent) => agent.id === id)?.name ?? id
  const composer = useComposer({ machine: LOCAL, sessionId: thread.id, entries: [], reportTimings: false })
  const ask = asking(thread)
  const asker = agents.find((agent) => ask && agent.id === by(ask))
  const { sessions } = useListedSessions()
  const busy = sessions.filter((session) => buildIds(thread).includes(session.id) && sessionGlyphState(session) === "running")
  const state: ThreadState = { items: thread.items, needs_you: false, working: false }
  const first = agents.length > 1 ? `${lead?.name}, lead` : lead?.name ?? ""
  const named = mentioned(composer.draft, agents)
  // An @name in the draft wins over the picker, so it never goes to the lead instead.
  const addressee = named.length ? named.map(name).join(", ") : to === "all" ? "Everyone" : to ? name(to) : first
  // The open inspector marks where that agent's context begins.
  const start = held && turn !== undefined ? (held.summary && turn > held.start ? held.start : thread.items[0]?.seq) : undefined
  const items = start === undefined ? thread.items : thread.items.flatMap((item) => (item.seq === start ? [{ kind: "context-start", seq: item.seq - 0.7 }, item] : [item]))
  const stop = () => {
    for (const session of busy) void api(`/api/sessions/${encodeURIComponent(session.id)}/conversation/cancel`, { machine: session.machine, method: "POST" })
  }
  return (
    <div className="relative flex h-full min-h-0">
    <div className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-(--window)">
      <StickyHead actions={<>
        {members.length > 0 && <button type="button" aria-pressed={Boolean(shown)} className={cn(quiet, "shrink-0 max-[760px]:hidden")} onClick={toggle}>Context</button>}
        {busy.length > 0 && <button type="button" className={cn(bold, "shrink-0 self-center max-[760px]:hidden")} onClick={stop}>Stop</button>}
        <Menu>
          <MenuTrigger render={<button type="button" className={cn(quiet, "shrink-0")} />}>More</MenuTrigger>
          <MenuContent align="end">
            {phone && members.length > 0 && <MenuItem onClick={toggle}>Context</MenuItem>}
            {phone && busy.length > 0 && <MenuItem onClick={stop}>Stop</MenuItem>}
            <MenuItem onClick={() => { void navigate({ to: "/agents" }).then(() => removeThread(thread.id)) }}>Delete thread</MenuItem>
          </MenuContent>
        </Menu>
      </>}>
        <span className="contents max-[760px]:hidden"><Faces agents={agents} size={24} /></span>
        <h1 tabIndex={-1} className="min-w-0 truncate text-(length:--t-body) font-[650]">{thread.title}</h1>
      </StickyHead>
      <div ref={scrollRef} tabIndex={0} aria-label="Conversation"
        className="min-h-0 min-w-0 flex-1 overflow-auto px-(--origin) pt-(--s5) pb-[calc(var(--composer-h,0px)+16px)] text-(length:--t-chat) leading-[1.6] [&_.md]:text-(length:--t-chat) [&_.md]:leading-[1.6]">
        <div className="w-full max-w-(--measure) [&_[data-slot=answer-actions]]:hidden">
          <ThreadView items={withSending(withAuthors(items), [], composer.pendingSends)} machine={LOCAL} sessionId={thread.id} pinRequests
            custom={(item) => {
              if (item.kind === "build") return <BuildRow id={(item.data as { sessionId: string }).sessionId} />
              const data = item.data as { by: string; id: string; ids: string[]; trigger: string }
              if (item.kind === "handoff") return <HandoffRow handoff={item.data as Handoff} name={name} />
              if (item.kind === "trigger") return <WakeRow trigger={data.trigger} />
              if (item.kind === "memory-used") return <UsedRow thread={thread} ids={data.ids} />
              if (item.kind === "memory") return <SaveRow thread={thread} id={data.id} who={name(data.by)} />
              if (item.kind === "context-start") return <p className="border-t-2 border-(--text) text-(length:--t-meta) font-semibold">{shown?.name}'s context starts here</p>
              if (item.kind !== "author") return
              const agent = agents.find((row) => row.id === by(item))
              const seq = item.seq! + 0.5
              const pressed = seq === turn && item.data !== undefined && by(item) === openAgent
              return agent && <p className="flex items-center gap-(--s5) text-(length:--t-body) font-[650]"><Link to="/agents/crew/$id" params={{ id: agent.id }} className="inline-flex items-center gap-(--s3) hover:bg-(--press)"><span aria-hidden className="flex"><Face agent={agent} size={24} /></span>{agent.name}</Link>
                {shown && held && thread.context?.[agent.id] && <button type="button" aria-pressed={pressed} onClick={() => inspect(`${agent.id}@${seq}`)}
                  className={cn("cursor-pointer text-(length:--t-meta) font-normal hover:bg-(--press) max-[760px]:min-h-11", pressed ? cn("font-bold", underlined) : "text-(--text2)")}>{pressed ? "Shown in context" : "Show context"}</button>}
              </p>
            }} />
        </div>
      </div>
      <Composer composer={composer} machine={LOCAL} machineName="" sessionId={thread.id} parent={state}
        history={{ transcript: state, older: undefined, entries: [], hasOlder: false, loadOlder: async () => undefined, historyKey: thread.id }}
        mentions={agents.map((agent) => agent.name)} commands={[]} starting={false} resumable={false} awaitingSignIn={false} needsUpdate={false} onGoalCommand={() => {}}
        threadScrollRef={scrollRef} stickToBottomRef={stickRef}
        to={<span className="flex shrink-0 items-center gap-(--s2)">To{" "}
          {agents.length > 1 && !named.length ? (
            <Picker label="To" className={underlined} value={addressee} current={to}
              items={[{ value: "", label: first }, ...agents.slice(1).map((agent) => ({ value: agent.id, label: agent.name, icon: <Face agent={agent} size={20} /> })), { value: "all", label: "Everyone" }]} onPick={setTo} />
          ) : <span>{addressee}</span>}
        </span>}>
        <RequestDock items={thread.items} machine={LOCAL} sessionId={thread.id} agent={asker?.name ?? "the agent"} scope={(ask?.data as { scope?: string } | undefined)?.scope}
          who={asker && <Face agent={asker} size={24} state="needs" />} />
      </Composer>
    </div>
    {shown && turn !== undefined && <Inspector thread={thread} members={members} agent={shown} turn={turn} onPick={inspect} onClose={() => inspect()} />}
    </div>
  )
}
