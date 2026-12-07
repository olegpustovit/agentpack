// What an agent's context holds, and the edits a person can make to it.
import { atQuery, filterAtHints } from "@/features/conversation/composer-hints"
import type { Context, Thread } from "./store"

export const estimate = (text: string) => Math.ceil(text.length / 4)
export const tokens = (n: number) => (n < 1000 ? String(n) : `${+(n / 1000).toFixed(1)}k`)
export const measured = (used?: number, size?: number) => used !== undefined && size ? `${Math.round((used / size) * 100)}% of ${tokens(size)}` : undefined

/** Members the text names with @Name, in member order. */
export const mentioned = (text: string, members: { id: string; name: string }[]) =>
  members.filter(({ name }) => new RegExp(`(^|\\s)@${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\w-])`, "i").test(text)).map((member) => member.id)

/** The @fragment being typed, completed to member names; a finished name offers nothing, so Enter sends. */
export const mentionHints = (before: string, names: string[]) =>
  filterAtHints(before, names).filter((hint) => hint.value.slice(1).toLowerCase() !== atQuery(before)).map((hint) => ({ ...hint, description: "" }))

const postText = (data: unknown) => (data as { text?: { text?: string } }).text?.text ?? ""
const isPost = (kind: string) => kind.endsWith("_message_chunk")

/** The seq of each reply: the first message of each unbroken run by one member. */
export function turns(thread: Thread): { agent: string; seq: number }[] {
  let speaker: string | undefined
  return thread.items.flatMap((item) => {
    if (item.kind === "user_message_chunk") speaker = undefined
    const by = (item.data as { by?: string }).by
    if (item.kind !== "agent_message_chunk" || !by || by === speaker) return []
    speaker = by
    return [{ agent: by, seq: item.seq! }]
  })
}

/** What went into the turn at `seq`. */
export function receipt(thread: Thread, context: Context, seq: number) {
  const summarized = Boolean(context.summary) && seq > context.start
  const before = thread.items.filter((item) => isPost(item.kind) && item.seq! < seq)
  const posts = summarized ? before.filter((item) => item.seq! >= context.start) : before
  const memories = (thread.memories ?? []).filter((memory) => context.memories.includes(memory.id))
  const results = context.results.filter((result) => result.seq < seq)
  const sum = (list: number[]) => list.reduce((x, y) => x + y, 0)
  return {
    posts, memories, results,
    summary: summarized ? context.summary : undefined,
    covered: before.length - posts.length,
    sizes: {
      memories: sum(memories.map((memory) => estimate(memory.text))),
      posts: sum(posts.map((item) => estimate(postText(item.data)))),
      results: sum(results.map((result) => result.tokens)),
    },
  }
}

/** Gone from the ledger, so gone from every context and receipt. */
export const forget = (thread: Thread, id: string): Thread => ({
  ...thread,
  memories: thread.memories?.filter((memory) => memory.id !== id),
  context: thread.context && Object.fromEntries(Object.entries(thread.context).map(([agent, context]) => [agent, { ...context, memories: context.memories.filter((row) => row !== id) }])),
})
