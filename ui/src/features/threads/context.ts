// Context size formatting, @mentions and session tags for agent threads.
import { atQuery, filterAtHints, type ComposerHint } from "@/features/conversation/composer-hints"

export const estimate = (text: string) => Math.ceil(text.length / 4)
export const tokens = (n: number) => (n < 1000 ? String(n) : `${+(n / 1000).toFixed(1)}k`)
export const measured = (used?: number, size?: number) => (used !== undefined && size ? `${Math.round((used / size) * 100)}% of ${tokens(size)}` : undefined)

const escaped = (name: string) => name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")

/** Agents the text names with @Name, in text order; where two names start at one @, the longer wins. */
export function mentioned(text: string, members: { id: string; name: string }[]) {
  const hits = members.flatMap(({ id, name }) => {
    const match = new RegExp(`(^|\\s)@${escaped(name)}(?![\\w-])`, "i").exec(text)
    return match ? [{ id, at: match.index + match[1]!.length, length: name.length }] : []
  })
  return hits.filter((hit) => !hits.some((other) => other.at === hit.at && other.length > hit.length)).sort((a, b) => a.at - b.at).map((hit) => hit.id)
}

/** Where a chat message that opens with @Agent goes: that agent's Crew thread, the one that started this chat if it is in it, else its newest. */
export function crewRoute(text: string, agents: { id: string; name: string }[], threads: { id: string; members: string[]; builds: { session_id: string }[]; updated_at: string }[], sessionId: string) {
  const agent = agents.find(({ id }) => id === mentioned(text, agents)[0])
  if (!agent || !text.trimStart().toLowerCase().startsWith("@" + agent.name.toLowerCase())) return undefined
  const own = threads.filter((thread) => thread.members.includes(agent.id))
  const thread = own.find((row) => row.builds.some((build) => build.session_id === sessionId)) ?? own.toSorted((a, b) => b.updated_at.localeCompare(a.updated_at))[0]
  return thread && { thread: thread.id, agent: agent.id, name: agent.name }
}

/** The @fragment being typed, completed to member names; a finished name offers nothing, so Enter sends. */
export const mentionHints = (before: string, names: string[]) =>
  filterAtHints(before, names).filter((hint) => hint.value.slice(1).toLowerCase() !== atQuery(before)).map((hint) => ({ ...hint, description: "" }))

/** A session the @ picker can tag: its node is the gateway's real ID, so the tag reads the same on every machine. */
export type SessionRef = { id: string; node: string; label: string; detail: string; attention: 0 | 1 | 2; at: number }

/** A session reference in message text: Markdown the agents read, and the thread draws as a link. It never messages the session. */
export const sessionTag = (ref: Pick<SessionRef, "id" | "node" | "label">) =>
  `[${ref.label.replace(/[[\]@\s]+/g, " ").trim() || ref.id}](/sessions/${ref.node}/${ref.id})`

/** Agents first, then sessions by how well they match, needs-you and working first, newest first. */
export function referenceHints(before: string, names: string[], sessions: SessionRef[]): ComposerHint[] {
  const query = atQuery(before)
  if (query === undefined) return []
  const agents = mentionHints(before, names).map((hint) => ({ ...hint, source: "crew" as const }))
  // A finished name sends on Enter instead of picking a session.
  if (names.some((name) => name.toLowerCase() === query)) return agents
  const score = (ref: SessionRef) => {
    const label = ref.label.toLowerCase()
    return label.startsWith(query) ? 0 : label.includes(query) ? 1 : `${ref.detail} ${ref.id}`.toLowerCase().includes(query) ? 2 : 3
  }
  const ranked = sessions.map((ref) => ({ ref, score: score(ref) })).filter(({ score }) => score < 3)
    .sort((a, b) => a.score - b.score || a.ref.attention - b.ref.attention || b.ref.at - a.ref.at || a.ref.id.localeCompare(b.ref.id))
  return [...agents, ...ranked.slice(0, 8).map(({ ref }) => ({ value: sessionTag(ref), label: ref.label, description: ref.detail, source: "session" as const }))]
}

/** Pasted text with each known session ID turned into its tag; undefined when it names none. */
export function tagSessionIds(text: string, find: (id: string) => SessionRef | undefined): string | undefined {
  const out = text.replace(/(?<![\w/-])session-[A-Za-z0-9]+(?![\w-])/g, (id) => { const ref = find(id); return ref ? sessionTag(ref) : id })
  return out === text ? undefined : out
}

export type MessagePart = { text: string; agent?: string; node?: string; session?: string }

/** Splits a posted message into plain text, @member mentions and session tags. */
export function messageParts(text: string, members: { id: string; name: string }[]): MessagePart[] {
  // Longest first, so "@Fleet observer" is not read as "@Fleet".
  const names = members.map(({ name }) => name).sort((a, b) => b.length - a.length).map(escaped).join("|")
  const pattern = new RegExp(`\\[([^\\]\\n]+)\\]\\(/sessions/([\\w.:-]+)/(session-[A-Za-z0-9]+)\\)${names ? `|(^|\\s)@(${names})(?![\\w-])` : ""}`, "gi")
  const parts: MessagePart[] = []
  let last = 0
  for (const match of text.matchAll(pattern)) {
    const start = match.index + (match[4]?.length ?? 0)
    if (start > last) parts.push({ text: text.slice(last, start) })
    if (match[1]) parts.push({ text: match[1], node: match[2], session: match[3] })
    else parts.push({ text: "@" + match[5], agent: members.find(({ name }) => name.toLowerCase() === match[5]!.toLowerCase())?.id })
    last = match.index + match[0].length
  }
  if (last < text.length) parts.push({ text: text.slice(last) })
  return parts
}
