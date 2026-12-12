import { contextActions, declaredControls } from "@/components/kit/context-actions"
import { LoadError, RowSkeleton } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { Link, useNavigate, useParams } from "@tanstack/react-router"
import { useLayoutEffect, useRef, useState } from "react"
import { useCrewAgents } from "@/features/crew/queries"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { ColumnHead, headWord } from "@/features/shell/column-head"
import { plural, shortAge } from "@/lib/format"
import { flipList } from "@/motion"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { Faces } from "./faces"
import { byAttention, useCrewThreads, useDeleteThread, type CrewThreadSummary } from "./queries"

export function ThreadList() {
  const { threads, data, error, isPending, refetch } = useCrewThreads()
  const { agents, allAgents } = useCrewAgents()
  const navigate = useNavigate()
  const { sessions } = useListedSessions()
  const { threadId } = useParams({ strict: false }) as { threadId?: string }
  const [find, setFind] = useState<string | null>(null)
  const [deleting, setDeleting] = useState<CrewThreadSummary>()
  const deleteThread = useDeleteThread()
  const now = useNow(true, 60_000)
  const nav = useRef<HTMLElement>(null)
  useLayoutEffect(() => flipList(nav.current, "a[href]"), [])
  const name = (id?: string) => allAgents.find((agent) => agent.id === id)?.name
  const needle = find?.trim().toLowerCase()
  const rows = byAttention(threads).filter((thread) => !needle ||
    [thread.title, ...thread.members.map(name), thread.last_item?.text].join(" ").toLowerCase().includes(needle))

  return (
    <div className="flex h-full min-h-0 flex-col bg-(--bg)">
      <ColumnHead view="agents" find={find} onFind={setFind} findLabel="Find a thread" findHint="Title, agent, words"
        create={<Link to="/agents/new-thread" data-ui="sidebar.new-thread" {...contextActions(() => agents.slice(0, 7).map((agent) => ({
          label: "New thread with " + agent.name,
          run: () => void navigate({ to: "/agents/new-thread", search: { with: agent.id } }),
        })))} className={headWord}>New</Link>} />
      <nav ref={nav} aria-label="Threads" className="min-h-0 flex-1 overflow-y-auto">
        {isPending && <RowSkeleton lines={2} className="mx-(--margin)" />}
        {!data && error && <LoadError className="px-(--s5)" what="threads" error={error} retry={() => void refetch()} />}
        {rows.map((thread) => {
          const ask = thread.asks > 0
          const asker = ask ? (thread.asking_agent ?? thread.lead) : undefined
          const busyBuilds = thread.builds.filter((b) => sessions.some((session) => session.id === b.session_id && sessionGlyphState(session) === "running"))
          const buildCount = Math.max(thread.working_builds, busyBuilds.length)
          const lastSpeaker = thread.last_item?.author_kind === "owner" ? "You" : name(thread.last_item?.author_id)
          const actor = name(asker ?? (busyBuilds.length ? busyBuilds.at(-1)?.agent_id : thread.working ? thread.working_agent : undefined)) ?? lastSpeaker ?? name(thread.lead) ?? "You"
          const status = ask ? "asks you" : buildCount > 0 ? `working on ${plural(buildCount, "build")}` : thread.working ? "working" : thread.last_item?.text
          const meta = [actor, status].filter(Boolean).join(" · ")
          const stamp = Date.parse(thread.updated_at)
          const selected = thread.id === threadId
          const members = allAgents.filter((agent) => thread.members.includes(agent.id))
          const editable = members.filter((agent) => !agent.pending)
          return (
            <div key={thread.id} data-context-row className="relative">
              {(ask || selected) && <span aria-hidden data-motion={ask ? "needs" : undefined} className={cn("absolute inset-y-0.5 left-0", ask ? "w-1.5 bg-(--signal)" : "w-[3px] bg-(--text)")} />}
              <Link to="/agents/t/$threadId" params={{ threadId: thread.id }} data-context-label="Open thread" data-context-copy-link
                {...contextActions((event) => [
                  ...declaredControls(event.currentTarget),
                  ...editable.map((agent) => ({
                    label: members.length === 1 ? "Agent settings…" : agent.name + " settings…",
                    run: () => void navigate({ to: "/agents/crew/$id", params: { id: agent.id }, search: { edit: "1" } }),
                  })),
                  { label: "Delete thread…", danger: true, group: 1, run: () => setDeleting(thread) },
                ])} aria-current={selected ? "true" : undefined}
                className="flex min-h-(--row-list) items-center gap-(--s4) px-(--s5) hover:bg-(--press) focus-visible:bg-(--press) max-[760px]:px-(--margin) max-[760px]:py-2">
                <Faces agents={members} asks={asker} />
                <span className="min-w-0 flex-1">
                  <span className={cn("block truncate text-(length:--t-body) leading-5 font-medium", ask ? "font-bold" : selected && "font-[650]")}>{thread.title || "Untitled thread"}</span>
                  <span className="flex gap-1 text-(length:--t-meta) leading-[17px] whitespace-nowrap text-(--text2) tabular-nums">
                    <span className="min-w-0 truncate">{meta}</span>
                    {!Number.isNaN(stamp) && <span className="shrink-0">· {shortAge(new Date(stamp), now)}</span>}
                  </span>
                </span>
              </Link>
            </div>
          )
        })}
        <ConfirmAlert open={Boolean(deleting)} onOpenChange={(open) => { if (!open) setDeleting(undefined) }}>
          {deleting && <ConfirmAlertContent title={`Delete ${deleting.title || "this thread"}?`}
            description="Running replies stop and the thread leaves your list."
            destructiveLabel="Delete"
            onConfirm={() => {
              setDeleting(undefined)
              deleteThread.mutate(deleting.id)
              if (deleting.id === threadId) void navigate({ to: "/agents" })
            }} />}
        </ConfirmAlert>
        {needle && data && rows.length === 0 && <p className="px-(--s5) py-3 text-(length:--t-body) text-(--text2) max-[760px]:px-(--margin)">No thread matches.</p>}
      </nav>
    </div>
  )
}
