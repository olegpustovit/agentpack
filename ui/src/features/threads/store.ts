// Threads with your agents, kept in memory: the prototype's stand-in for a replicated table. demo.ts seeds it.
import { useSyncExternalStore } from "react"
import { isOpenRequest } from "@/features/conversation/reducer"
import type { ThreadItem } from "@/features/conversation/model"

export type Memory = { id: string; text: string; scope: string; source: string; proposed?: boolean }
// What agentpack sends one member. Every turn is a fresh session; a turn's seq is the first post of its reply.
export type Context = {
  size?: number
  used?: Record<number, number> // measured, per turn; absent when its harness reports no context size
  memories: string[]
  removed?: string[]
  summary?: string
  start: number // seq of the first post sent whole; the summary covers what is above
  results: { name: string; tokens: number; seq: number }[]
}
export type Thread = { id: string; title: string; agents: string[]; items: ThreadItem[]; at: number; memories?: Memory[]; context?: Record<string, Context> }

let threads: Thread[] = []
const listeners = new Set<() => void>()
const set = (next: Thread[]) => {
  threads = next
  for (const listener of listeners) listener()
}
const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => void listeners.delete(listener)
}

export const useThreads = () => useSyncExternalStore(subscribe, () => threads)
export const onThreads = subscribe
export const getThreads = () => threads
export const seedThreads = set
export const addThread = (thread: Thread) => set([thread, ...threads])
export const removeThread = (id: string) => set(threads.filter((thread) => thread.id !== id))
export const updateThread = (id: string, change: (thread: Thread) => Thread) => set(threads.map((thread) => (thread.id === id ? change(thread) : thread)))

export const asking = (thread: Thread) => thread.items.find(isOpenRequest)
export const buildIds = (thread: Thread) => thread.items.flatMap((item) => (item.kind === "build" ? [(item.data as { sessionId: string }).sessionId] : []))
// Needs you first, then newest.
export const byAttention = (list: Thread[]) => list.toSorted((a, b) => Number(Boolean(asking(b))) - Number(Boolean(asking(a))) || b.at - a.at)
