import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { identityQuery } from "@/features/machines/queries"
import { LOCAL } from "@/lib/api"
import { basename, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { value as underlined } from "./galley"
import { projectDirectory } from "./git"
import { buildList, sessionLabel } from "./group"
import { useListedSessions } from "./queries"
import { sessionGlyphState } from "./session-status"

/** The route machine for a gateway node ID; this gateway's own ID is LOCAL. */
export function useNodeMachine() {
  const self = useQuery(identityQuery).data?.node.id
  return (node: string) => !node || node === LOCAL || node === self ? LOCAL : node
}

const card = "flex min-w-0 flex-col border-l-2 border-(--text) py-(--s1) ps-(--s5) text-(length:--t-small) leading-5"

/** A Build or chat as a card that opens it. Live state comes from the session list, else what the item recorded; opening never sends anything. */
export function SessionCard({ node = "", sessionId, title, kind, state = "done", result }: {
  node?: string
  sessionId: string
  title?: string
  kind: string
  state?: string
  result?: string
}) {
  const { sessions } = useListedSessions()
  const machineOf = useNodeMachine()
  const session = sessionId ? sessions.find((row) => row.id === sessionId) : undefined
  if (session) {
    const chats = buildList(sessions).families.get(session.id)?.chats.length ?? 0
    const glyph = sessionGlyphState(session)
    const word = glyph === "needsYou" ? "needs you" : glyph === "running" ? "working" : "done"
    return (
      <Link to="/sessions/$machine/$sessionId" params={{ machine: session.machine, sessionId: session.id }} data-slot="session-card"
        className={cn(card, "hover:bg-(--press) focus-visible:bg-(--press)")}>
        <span className={cn("truncate font-[650]", underlined)}>{sessionLabel(session)}</span>
        <span className="truncate text-(length:--t-meta) text-(--text2)">
          {kind} · <span className={cn(word !== "done" && "font-bold text-(--text)")}>{word}</span>
          {[chats ? plural(chats, "chat") : undefined, basename(projectDirectory(session)), session.machineName].filter(Boolean).map((part) => ` · ${part}`)}
        </span>
      </Link>
    )
  }
  const inner = (
    <>
      <span className={cn("truncate font-[650]", sessionId && underlined)}>{title || sessionId || kind}</span>
      <span className="truncate text-(length:--t-meta) text-(--text2)">
        {kind}{state && <> · <span className={cn(state !== "done" && state !== "completed" && "font-bold text-(--text)")}>{state}</span></>}
        {result && ` · ${result}`}
      </span>
    </>
  )
  return sessionId ? (
    <Link to="/sessions/$machine/$sessionId" params={{ machine: machineOf(node), sessionId }} data-slot="session-card"
      className={cn(card, "hover:bg-(--press) focus-visible:bg-(--press)")}>{inner}</Link>
  ) : <div className={card}>{inner}</div>
}
