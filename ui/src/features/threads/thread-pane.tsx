import { Link, useNavigate, useSearch } from "@tanstack/react-router"
import { useRef, useState } from "react"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Composer, useComposer, withSending } from "@/features/conversation/composer"
import { RequestDock } from "@/features/conversation/conversation-pane"
import { ThreadView } from "@/features/conversation/thread-view"
import type { ThreadItem, ThreadState } from "@/features/conversation/model"
import { useCrew } from "@/features/crew/store"
import { quiet, value as underlined } from "@/features/sessions/galley"
import { StickyHead } from "@/features/shell/column-head"
import { projectDirectory } from "@/features/sessions/git"
import { helperCount, sessionLabel, treeSessions } from "@/features/sessions/group"
import { Picker } from "@/features/sessions/picker"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { api, LOCAL } from "@/lib/api"
import { basename, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { percent } from "./context"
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
      className="flex min-h-(--ctl) min-w-0 items-center gap-(--s4) text-(length:--t-small) hover:bg-(--press) focus-visible:bg-(--press)">
      <span className={cn("w-16 shrink-0", word === "done" && "text-(--text2)")}>{word}</span>
      <span className="min-w-0 truncate">{sessionLabel(session)}</span>
      <span className="min-w-0 shrink-[3] truncate text-(--text2) max-[760px]:hidden">{[helpers ? plural(helpers, "helper") : undefined, basename(projectDirectory(session)), session.machineName].filter(Boolean).join(" · ")}</span>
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
  const scrollRef = useRef<HTMLDivElement>(null)
  const stickRef = useRef(true)
  const [to, setTo] = useState("")
  const lead = agents[0]
  const { context: open } = useSearch({ strict: false }) as { context?: string }
  const inspect = (context?: string) => void navigate({ to: ".", search: context ? { context } : {}, replace: true })
  const shown = agents.find((agent) => agent.id === open)
  const held = shown && thread.context?.[shown.id]
  const name = (id: string) => agents.find((agent) => agent.id === id)?.name ?? id
  const composer = useComposer({ machine: LOCAL, sessionId: thread.id, entries: [], reportTimings: false })
  const ask = asking(thread)
  const asker = agents.find((agent) => ask && agent.id === by(ask))
  const { sessions } = useListedSessions()
  const busy = sessions.filter((session) => buildIds(thread).includes(session.id) && sessionGlyphState(session) === "running")
  const state: ThreadState = { items: thread.items, needs_you: false, working: false }
  const first = agents.length > 1 ? `${lead?.name}, lead` : lead?.name ?? ""
  const addressee = to === "all" ? "Everyone" : to ? name(to) : first
  // The open inspector marks where that agent's context begins.
  const items = held ? thread.items.flatMap((item) => (item.seq === held.start ? [{ kind: "context-start", seq: item.seq - 0.7 }, item] : [item])) : thread.items
  const meters = thread.context && agents.map((agent) => (
    <button key={agent.id} type="button" aria-pressed={agent.id === open} onClick={() => inspect(agent.id === open ? undefined : agent.id)}
      className="shrink-0 cursor-pointer text-(length:--t-meta) whitespace-nowrap text-(--text2) tabular-nums hover:bg-(--press) aria-pressed:font-[650] aria-pressed:text-(--text) max-[760px]:min-h-11">
      {agent.name} {percent(thread.context?.[agent.id])}
    </button>
  ))
  return (
    <div className="relative flex h-full min-h-0">
    <div className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-(--window)">
      <StickyHead actions={<>
        {busy.length > 0 && <button type="button" className={cn(quiet, "shrink-0")} onClick={() => {
          for (const session of busy) void api(`/api/sessions/${encodeURIComponent(session.id)}/conversation/cancel`, { machine: session.machine, method: "POST" })
        }}>Stop</button>}
        <Menu>
          <MenuTrigger render={<button type="button" className={cn(quiet, "shrink-0")} />}>More</MenuTrigger>
          <MenuContent align="end">
            <MenuItem onClick={() => { void navigate({ to: "/agents" }).then(() => removeThread(thread.id)) }}>Delete thread</MenuItem>
          </MenuContent>
        </Menu>
      </>}>
        <Faces agents={agents} size={20} />
        <h1 tabIndex={-1} className="min-w-0 truncate text-(length:--t-body) font-[650]">{thread.title}</h1>
        {meters ? <span className="flex shrink-0 gap-(--s5) max-[760px]:hidden">{meters}</span>
          : <span className="min-w-0 shrink-[3] truncate text-(length:--t-meta) text-(--text2)">{agents.map((agent) => agent.name).join(", ")}</span>}
      </StickyHead>
      {meters && <div className="hidden shrink-0 gap-(--s6) px-(--origin) max-[760px]:flex">{meters}</div>}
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
              return agent && <p className="flex items-center gap-(--s3) text-(length:--t-body) font-[650]"><Face agent={agent} size={20} />{agent.name}</p>
            }} />
        </div>
      </div>
      <Composer composer={composer} machine={LOCAL} machineName="" sessionId={thread.id} parent={state}
        history={{ transcript: state, older: undefined, entries: [], hasOlder: false, loadOlder: async () => undefined, historyKey: thread.id }}
        commands={[]} starting={false} resumable={false} awaitingSignIn={false} needsUpdate={false} onGoalCommand={() => {}}
        threadScrollRef={scrollRef} stickToBottomRef={stickRef}
        to={<span className="flex shrink-0 items-center gap-(--s2)">To{" "}
          {agents.length > 1 ? (
            <Picker label="To" className={underlined} value={addressee} current={to}
              items={[{ value: "", label: first }, ...agents.slice(1).map((agent) => ({ value: agent.id, label: agent.name, icon: <Face agent={agent} size={20} /> })), { value: "all", label: "Everyone" }]} onPick={setTo} />
          ) : <span>{addressee}</span>}
        </span>}>
        <RequestDock items={thread.items} machine={LOCAL} sessionId={thread.id} agent={asker?.name ?? "the agent"} scope={(ask?.data as { scope?: string } | undefined)?.scope}
          who={asker && <Face agent={asker} size={20} state="needs" />} />
      </Composer>
    </div>
    {shown && held && <Inspector thread={thread} agent={shown.id} name={shown.name} context={held} onClose={() => inspect()} />}
    </div>
  )
}
