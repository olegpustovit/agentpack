// What an agent's context holds, and the edits a person can make to it.
import type { Context, Thread } from "./store"

export const REBUILD_AT = 0.7
export const estimate = (text: string) => Math.ceil(text.length / 4)
export const tokens = (n: number) => (n < 1000 ? String(n) : `${(n / 1000).toFixed(1)}k`)
export const percent = (context?: Context) => context?.used !== undefined && context.size ? `${Math.round((context.used / context.size) * 100)}%` : "not reported"

const postText = (data: unknown) => (data as { text?: { text?: string } }).text?.text ?? ""

export function parts(thread: Thread, context: Context) {
  const posts = thread.items.filter((item) => item.seq! >= context.start && item.kind.endsWith("_message_chunk"))
  const memories = (thread.memories ?? []).filter((memory) => context.memories.includes(memory.id))
  const sum = (list: number[]) => list.reduce((a, b) => a + b, 0)
  const sizes = {
    memories: sum(memories.map((memory) => estimate(memory.text))),
    summary: estimate(context.summary ?? ""),
    posts: sum(posts.map((item) => estimate(postText(item.data)))),
    tools: sum(context.tools.filter((tool) => !tool.cleared).map((tool) => tool.tokens)),
    files: sum(context.files.map((file) => file.tokens)),
  }
  // The harness prompt and tool schemas: what is left of the measured total.
  const unseen = context.used === undefined ? undefined : Math.max(0, context.used - sum(Object.values(sizes)))
  return { posts, memories, sizes, unseen }
}

/** A fresh session from summary and memory: tool results and removed facts do not come along. */
export function rebuild(thread: Thread, agent: string): Thread {
  const context = thread.context?.[agent]
  if (!context) return thread
  const memories = context.memories.filter((id) => !context.removed?.includes(id))
  const dropped = parts(thread, context).sizes.tools + (thread.memories ?? []).filter((m) => context.removed?.includes(m.id)).reduce((n, m) => n + estimate(m.text), 0)
  const next: Context = {
    ...context, memories, removed: [], rebuilt: "just now",
    used: context.used === undefined ? undefined : Math.max(0, context.used - dropped),
    tools: context.tools.map((tool) => ({ ...tool, cleared: true })),
  }
  return { ...thread, context: { ...thread.context, [agent]: next } }
}

/** Gone from the ledger, so gone from every context and receipt. */
export const forget = (thread: Thread, id: string): Thread => ({
  ...thread,
  memories: thread.memories?.filter((memory) => memory.id !== id),
  context: thread.context && Object.fromEntries(Object.entries(thread.context).map(([agent, context]) => [agent, { ...context, memories: context.memories.filter((row) => row !== id) }])),
})
