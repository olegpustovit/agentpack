import { Link, useNavigate } from "@tanstack/react-router"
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
import { Face, Faces } from "./faces"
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
  const [to, setTo] = useState(agents.length > 1 ? "" : agents[0]?.id ?? "")
  const composer = useComposer({ machine: LOCAL, sessionId: thread.id, entries: [], reportTimings: false })
  const ask = asking(thread)
  const asker = agents.find((agent) => ask && agent.id === by(ask))
  const { sessions } = useListedSessions()
  const busy = sessions.filter((session) => buildIds(thread).includes(session.id) && sessionGlyphState(session) === "running")
  const state: ThreadState = { items: thread.items, needs_you: false, working: false }
  const addressee = agents.find((agent) => agent.id === to)?.name ?? "Everyone"
  return (
    <div className="relative flex h-full min-h-0 flex-col bg-(--window)">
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
        <span className="min-w-0 shrink-[3] truncate text-(length:--t-meta) text-(--text2)">{agents.map((agent) => agent.name).join(", ")}</span>
      </StickyHead>
      <div ref={scrollRef} tabIndex={0} aria-label="Conversation"
        className="min-h-0 min-w-0 flex-1 overflow-auto px-(--origin) pt-(--s5) pb-[calc(var(--composer-h,0px)+16px)] text-(length:--t-chat) leading-[1.6] [&_.md]:text-(length:--t-chat) [&_.md]:leading-[1.6]">
        <div className="w-full max-w-(--measure) [&_[data-slot=answer-actions]]:hidden">
          <ThreadView items={withSending(withAuthors(thread.items), [], composer.pendingSends)} machine={LOCAL} sessionId={thread.id} pinRequests
            custom={(item) => {
              if (item.kind === "build") return <BuildRow id={(item.data as { sessionId: string }).sessionId} />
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
              items={[{ value: "", label: "Everyone" }, ...agents.map((agent) => ({ value: agent.id, label: agent.name, icon: <Face agent={agent} size={20} /> }))]} onPick={setTo} />
          ) : <span>{addressee}</span>}
        </span>}>
        <RequestDock items={thread.items} machine={LOCAL} sessionId={thread.id} agent={asker?.name ?? "the agent"} scope={(ask?.data as { scope?: string } | undefined)?.scope}
          who={asker && <Face agent={asker} size={20} state="needs" />} />
      </Composer>
    </div>
  )
}
