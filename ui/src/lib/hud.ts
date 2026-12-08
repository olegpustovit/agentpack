import { traceOf } from "./api"
import { useEffect, useState, useSyncExternalStore } from "react"

// Outcomes of actions that finished out of sight. There are no toasts: the frame's activity
// viewer shows the latest one in place.
export type Activity = { id: number; tone: "done" | "failed"; message: string; at: number; retry?: () => void; undo?: () => void; trace?: string }

const HISTORY_LIMIT = 20
let log: Activity[] = []
let next = 0
const watchers = new Set<() => void>()
const publish = (list: Activity[]) => {
  log = list
  for (const notify of watchers) notify()
}

export function useActivity(): Activity[] {
  return useSyncExternalStore(
    (notify) => {
      watchers.add(notify)
      return () => watchers.delete(notify)
    },
    () => log,
  )
}

export function dismissActivity(id: number) {
  publish(log.filter((item) => item.id !== id))
}

export function clearActivity() {
  publish([])
}

// Plain functions so any module can report an outcome without a hook.
// Failures stay in the frame until dismissed or retried, per the alert model.
export const hud = {
  // `undo` reverses the outcome; the viewer offers it while the outcome shows.
  success(message: string, undo?: () => void) {
    const failures = log.filter((item) => item.tone === "failed")
    const outcomes = log.filter((item) => item.tone === "done").slice(0, HISTORY_LIMIT - 1)
    publish([...failures, { id: ++next, tone: "done", message, at: Date.now(), undo }, ...outcomes])
  },
  // `cause` is the failure; its trace shows beside the message so the person can look it up.
  error(message: string, retry: (() => void) | undefined, cause: unknown) {
    publish([{ id: ++next, tone: "failed", message, at: Date.now(), retry, trace: traceOf(cause) }, ...log.filter((item) => item.tone !== "failed" || item.message !== message)])
  },
}

// Copying is silent, as on the desktop: the control that copied says so for a moment (useCopied), and
// only a failure is reported. navigator.clipboard is undefined on plain-HTTP gateway origins.
export function copyText(text: string, failure = "Couldn't copy. Select the text and copy it manually."): Promise<boolean> {
  return (navigator.clipboard?.writeText(text) ?? Promise.reject(new Error("Clipboard unavailable"))).then(
    () => true,
    (error: unknown) => {
      hud.error(failure, () => void copyText(text, failure), error)
      return false
    },
  )
}

// `copied` is true for 1.5 s after a successful copy, so a button can show a check in place of its icon.
export function useCopied(): [boolean, (text: string, failure?: string) => void] {
  const [copied, setCopied] = useState(false)
  useEffect(() => {
    if (!copied) return
    const timer = setTimeout(() => setCopied(false), 1500)
    return () => clearTimeout(timer)
  }, [copied])
  return [copied, (text, failure) => void copyText(text, failure).then(setCopied)]
}
