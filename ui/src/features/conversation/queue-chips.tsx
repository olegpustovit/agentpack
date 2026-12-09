import { useEffect, useId, useState } from "react"
import { Button } from "@/components/ui/button"
import { Pending } from "@/components/kit/feedback"
import { api } from "@/lib/api"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { promptText, type QueuedPrompt } from "./model"
import { conversationErrorMessage, conversationNeedsUpdate, promptNotQueued } from "./queries"

export const sendNowDismisses = "Send now dismisses the question and sends."

type QueueEdit = { id: string; action: "edit"; text: string } | { id: string; action: "remove" }

// Queued messages live in the worker, so every viewer sees and can change the same queue.
export function QueueChips({ queue, machine, sessionId, readOnly, steering, steerJoins, held, onSteer }: {
  queue: QueuedPrompt[]; machine: string; sessionId: string; readOnly?: boolean; steering?: string; steerJoins?: boolean
  /** A permission or question is open, so Send now dismisses it. */
  held?: boolean
  onSteer: (id: string) => void
}) {
  const [editing, setEditing] = useState<{ id: string; text: string }>()
  const [optimistic, setOptimistic] = useState<Record<string, { token: string; input: QueueEdit }>>({})
  const sendDescription = useId()
  const path = (id: string): `/api/${string}` => `/api/sessions/${encodeURIComponent(sessionId)}/conversation/queue/${encodeURIComponent(id)}`
  const change = useIntent({
    scope: { id: `queue:${machine}:${sessionId}` },
    request: (input: QueueEdit, idempotencyKey) =>
      input.action === "edit"
        ? api(path(input.id), { machine, method: "PATCH", body: { text: input.text }, idempotencyKey })
        : api(path(input.id), { machine, method: "DELETE", idempotencyKey }),
    apply: (input, token) => {
      setOptimistic((current) => ({ ...current, [input.id]: { input, token } }))
      setEditing((current) => current?.id === input.id ? undefined : current)
      return () => {
        setOptimistic((current) => {
          if (current[input.id]?.token !== token) return current
          const next = { ...current }
          delete next[input.id]
          return next
        })
        if (input.action === "edit") setEditing((current) => current ?? { id: input.id, text: input.text })
      }
    },
    failed: (error, input, retry) =>
      input.action === "edit" || !promptNotQueued(error) ? hud.error(
        conversationErrorMessage(machine, `${input.action} a queued message`, error),
        conversationNeedsUpdate(error) ? undefined : retry, error,
      ) : undefined,
  })
  useEffect(() => {
    setOptimistic((current) => {
      let next = current
      for (const id of Object.keys(current)) {
        const { input } = current[id]!
        const row = queue.find((item) => item.queueId === id)
        if (row && (input.action === "remove" || promptText(row) !== input.text)) continue
        if (next === current) next = { ...current }
        delete next[id]
      }
      return next
    })
  }, [queue])
  const cards = queue.filter((item) => optimistic[item.queueId]?.input.action !== "remove")
  if (cards.length === 0) return null
  return (
    <ul data-slot="prompt-queue" aria-label="Queued messages" className="flex flex-col gap-(--s2)">
      {!readOnly && cards.some((item) => !item.steer && !item.delivered) && (
        <li id={sendDescription} className="sr-only">
          {held ? sendNowDismisses : steerJoins ? "Send now adds the queued message to the current turn." : "Send now interrupts the current turn and sends the queued message."}
        </li>
      )}
      {cards.map((item) => {
        const edit = optimistic[item.queueId]?.input
        const text = edit?.action === "edit" ? edit.text : promptText(item)
        const images = item.images?.length ?? (item.image || item.resource_link ? 1 : 0)
        const isSteering = item.steer || steering === item.queueId
        const isEditing = editing?.id === item.queueId
        return (
          <li key={item.queueId} className="flex min-h-(--ctl) items-center gap-3 text-(length:--t-meta)">
            {isEditing ? (
              <form
                className="flex min-w-0 flex-1 items-center gap-(--s2)"
                onSubmit={(event) => {
                  event.preventDefault()
                  if (editing.text.trim()) change.mutate({ id: item.queueId, action: "edit", text: editing.text.trim() })
                }}
              >
                <input
                  aria-label="Edit queued message"
                  autoFocus
                  value={editing.text}
                  onChange={(event) => setEditing({ id: item.queueId, text: event.currentTarget.value })}
                  onKeyDown={(event) => {
                    if (event.key === "Escape") {
                      event.preventDefault()
                      setEditing(undefined)
                    }
                  }}
                  className="min-w-0 flex-1  bg-(--field) px-(--s2) py-(--s1) outline-none focus:ring-2 focus:ring-(--accent-soft)"
                />
                <Button type="submit" size="sm">Save</Button>
              </form>
            ) : (
              <Pending pending={!item.delivered} className="min-w-0 flex-1 truncate">
                <span className="text-(--fg3)">{item.delivered ? "Delivered: " : isSteering ? "Steering next: " : "Next: "}</span>
                {text || (images ? `${images} ${images === 1 ? "image" : "images"}` : "")}
                {text && images > 0 && <span className="text-(--fg3)"> · {images} {images === 1 ? "image" : "images"}</span>}
              </Pending>
            )}
            {!readOnly && !isEditing && !item.delivered && (
              <>
                {!isSteering && (
                  <Button type="button" size="sm" variant="ghost" aria-describedby={sendDescription} title={held ? sendNowDismisses : undefined} onClick={() => onSteer(item.queueId)}>
                    Send now
                  </Button>
                )}
                <Button type="button" size="sm" variant="ghost" aria-label="Edit queued message" onClick={() => setEditing({ id: item.queueId, text })}>
                  Edit
                </Button>
                <Button type="button" size="sm" variant="ghost" aria-label="Remove queued message" onClick={() => change.mutate({ id: item.queueId, action: "remove" })}>
                  Remove
                </Button>
              </>
            )}
          </li>
        )
      })}
    </ul>
  )
}
