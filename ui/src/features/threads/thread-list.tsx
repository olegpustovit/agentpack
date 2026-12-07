import { Link, useParams } from "@tanstack/react-router"
import { useState } from "react"
import { useCrew } from "@/features/crew/store"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { ColumnHead, headWord } from "@/features/shell/column-head"
import { plural, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { Faces } from "./faces"
import { asking, buildIds, byAttention, useThreads } from "./store"

type Said = { by?: string; text?: { text?: string } }

export function ThreadList() {
  const threads = useThreads()
  const { agents, chats } = useCrew()
  const { sessions } = useListedSessions()
  const { threadId } = useParams({ strict: false }) as { threadId?: string }
  const [find, setFind] = useState<string | null>(null)
  const now = useNow(true, 60_000)
  const name = (id?: string) => agents.find((agent) => agent.id === id)?.name
  const needle = find?.trim().toLowerCase()
  const rows = byAttention(threads).filter((thread) => !needle ||
    [thread.title, ...thread.agents.map(name), ...thread.items.map((item) => (item.data as Said).text?.text)].join(" ").toLowerCase().includes(needle))
  return (
    <div className="flex h-full min-h-0 flex-col bg-(--bg)">
      <ColumnHead view="agents" find={find} onFind={setFind} findLabel="Find a thread" findHint="Title, agent, words"
        create={<Link to="/agents/new-thread" data-ui="sidebar.new-thread" className={headWord}>New</Link>} />
      <nav aria-label="Threads" className="min-h-0 flex-1 overflow-y-auto">
        {rows.map((thread) => {
          const ask = asking(thread)
          const asker = ask && (ask.data as Said).by
          const busy = buildIds(thread).filter((id) => sessions.some((session) => session.id === id && sessionGlyphState(session) === "running"))
          const said = thread.items.findLast((item) => item.kind === "agent_message_chunk" || item.kind === "user_message_chunk")?.data as Said | undefined
          // Always who · state or last line · age.
          const meta = [name(asker ?? (busy.length ? chats[busy.at(-1)!] : said?.by)) ?? "You", ask ? "asks you" : busy.length ? `working on ${plural(busy.length, "build")}` : said?.text?.text]
          const selected = thread.id === threadId
          return (
            <div key={thread.id} className="relative">
              {(ask || selected) && <span aria-hidden data-motion={ask ? "needs" : undefined} className={cn("absolute inset-y-0.5 left-0", ask ? "w-1.5 bg-(--signal)" : "w-[3px] bg-(--text)")} />}
              <Link to="/agents/t/$threadId" params={{ threadId: thread.id }} aria-current={selected ? "true" : undefined}
                className="flex min-h-(--row-list) items-center gap-(--s4) px-(--s5) hover:bg-(--press) focus-visible:bg-(--press) max-[760px]:px-(--margin) max-[760px]:py-2">
                <Faces agents={agents.filter((agent) => thread.agents.includes(agent.id))} asks={asker} />
                <span className="min-w-0 flex-1">
                  <span className={cn("block truncate text-(length:--t-body) leading-5 font-medium", ask ? "font-bold" : selected && "font-[650]")}>{thread.title}</span>
                  <span className="flex gap-1 text-(length:--t-meta) leading-[17px] whitespace-nowrap text-(--text2) tabular-nums">
                    <span className="min-w-0 truncate">{meta.filter(Boolean).join(" · ")}</span>
                    <span className="shrink-0">· {shortAge(new Date(thread.at), now)}</span>
                  </span>
                </span>
              </Link>
            </div>
          )
        })}
        {needle && rows.length === 0 && <p className="px-(--s5) py-3 text-(length:--t-body) text-(--text2) max-[760px]:px-(--margin)">No thread matches.</p>}
      </nav>
    </div>
  )
}
