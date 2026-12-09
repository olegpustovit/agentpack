import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Pending } from "@/components/kit/feedback"
import { api, LOCAL } from "@/lib/api"
import type { GoalLimits, GoalState } from "@/lib/api-types"
import { goalElapsedMs, goalStateWords } from "@/lib/goal"
import { hud } from "@/lib/hud"
import { newIntentID } from "@/lib/intent"
import { useNow } from "@/lib/use-now"
import { conversationErrorMessage, conversationNeedsUpdate } from "./queries"

export type GoalAction = "pause" | "resume" | "clear"

const goalPath = (sessionId: string): `/api/${string}` => `/api/sessions/${encodeURIComponent(sessionId)}/conversation/goal`

// Set, edit, pause, resume and clear. The conversation stream records each change.
export function useGoalActions(machine: string, sessionId: string, goal?: GoalState) {
  const queryClient = useQueryClient()
  const queryKey = ["goal-intent", machine, sessionId]
  const { data: optimistic } = useQuery<{ id: string; goal?: GoalState | null }>({ queryKey, enabled: false })
  const scope = { id: `goal:${machine}:${sessionId}` }
  // Session rows carry the goal; the chat itself follows its stream.
  const refresh = () => {
    for (const key of [["m", LOCAL, "sessions"], ["m", LOCAL, "session-row"], ["m", machine, "sessions"]]) void queryClient.invalidateQueries({ queryKey: key })
  }
  function finish(id: string) {
    queryClient.setQueryData<typeof optimistic>(queryKey, (current) => current?.id === id ? { id } : current)
  }
  function apply(next: GoalState | null) {
    const id = newIntentID()
    queryClient.setQueryData(queryKey, { id, goal: next })
    return () => finish(id)
  }
  const set = useMutation({
    scope,
    mutationFn: ({ goal, edit }: { goal: { objective: string; checks?: string; limits?: GoalLimits }; edit: boolean }) =>
      api(goalPath(sessionId), { machine, method: edit ? "PATCH" : "POST", body: goal }),
    onMutate: (input) => apply({ ...goal, state: input.edit ? goal?.state ?? "active" : "active", ...input.goal }),
    onSuccess: (_, _input, finish) => { finish?.(); refresh() },
    onError: (error, input, rollback) => {
      rollback?.()
      hud.error(conversationErrorMessage(machine, "set the goal", error), conversationNeedsUpdate(error) ? undefined : () => set.mutate(input), error)
    },
  })
  const act = useMutation({
    scope,
    mutationFn: (action: GoalAction) =>
      action === "clear" ? api(goalPath(sessionId), { machine, method: "DELETE" }) : api(goalPath(sessionId), { machine, method: "PATCH", body: { action } }),
    onMutate: (action) => {
      const current = queryClient.getQueryData<typeof optimistic>(queryKey)?.goal ?? goal
      return action === "clear" ? apply(null) : current ? apply({ ...current, state: action === "pause" ? "paused" : "active", last_reason: undefined }) : undefined
    },
    onSuccess: (_, _action, finish) => { finish?.(); refresh() },
    onError: (error, action, rollback) => {
      rollback?.()
      hud.error(conversationErrorMessage(machine, `${action} the goal`, error), conversationNeedsUpdate(error) ? undefined : () => act.mutate(action), error)
    },
  })
  return { set, act, goal: optimistic?.goal === undefined ? goal : optimistic.goal ?? undefined, pending: optimistic?.goal !== undefined }
}

// "/goal", "/goal pause", "/goal fix the flaky test": what the composer should do with it.
export function parseGoalCommand(text: string): { kind: "sheet" } | { kind: "action"; action: GoalAction } | { kind: "set"; objective: string } | undefined {
  const match = /^\/goal(?:\s+([\s\S]*))?$/.exec(text.trim())
  if (!match) return undefined
  const rest = (match[1] ?? "").trim()
  if (!rest) return { kind: "sheet" }
  if (rest === "pause" || rest === "resume" || rest === "clear") return { kind: "action", action: rest }
  return { kind: "set", objective: rest }
}

type PlanEntry = { id?: string; status?: string; content?: string }

function goalTitle(goal: GoalState): string {
  const words = goalStateWords[goal.state]
  return goal.state === "blocked" && goal.last_reason === "sign-in required" ? `${words} · ${goal.last_reason}` : words
}

// A disabled Button ignores the pointer, which would hide the title that says why.
export function resumeGate(goal: GoalState, signInOpen?: boolean) {
  return goal.state === "blocked" && signInOpen ? { disabled: true, title: "Sign in first", className: "disabled:pointer-events-auto" } : {}
}

// Minutes are enough on a bar that sits on screen for hours; seconds only pull the eye.
function minutes(ms: number) {
  const h = Math.floor(ms / 3_600_000), m = Math.floor((ms % 3_600_000) / 60_000)
  return ms < 60_000 ? "<1 min" : h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`
}

// The goal takes the plan pill's slot and absorbs it: plan steps open from the bar.
// Resume is on the bar when the goal is parked; Pause, Edit and Clear sit in its ⋯ menu; details open below it.
export function GoalPill({
  goal,
  plan,
  readOnly,
  signInOpen,
  pending = false,
  onEdit,
  onAction,
}: {
  goal?: GoalState
  plan: PlanEntry[]
  readOnly?: boolean
  /** The agent waits for a sign-in, so a blocked goal cannot resume yet. */
  signInOpen?: boolean
  pending?: boolean
  onEdit: () => void
  onAction: (action: GoalAction) => void
}) {
  const [open, setOpen] = useState(false)
  const now = useNow(goal?.state === "active", 60_000)
  if (!goal && plan.length === 0) return null
  const done = plan.filter((entry) => entry.status === "completed").length
  const step = plan.find((entry) => entry.status === "in_progress") ?? plan.find((entry) => entry.status === "pending") ?? plan.at(-1)
  const parked = goal && goal.state !== "active"
  const tone = !goal ? "" : goal.state === "active" ? "text-(--accent)" : goal.state === "met" ? "text-(--ok-word)" : goal.state === "paused" ? "text-(--fg3)" : "text-(--warn-word)"
  const primary = goal && !readOnly && (goal.state === "paused" || goal.state === "blocked")
    ? <Button type="button" size="sm" variant="ghost" data-ui="goal.resume" {...resumeGate(goal, signInOpen)} onClick={() => onAction("resume")}>Resume</Button>
    : null
  return (
    <section data-slot={goal ? "goal-pill" : "plan-pill"} aria-label={goal ? "Goal" : "Plan"} className="overflow-hidden px-(--origin) text-(length:--t-meta) text-(--text2)">
      <div className="flex min-h-(--ctl) w-full max-w-(--measure) items-center gap-3">
        <button type="button" aria-expanded={open} data-ui="goal.details" onClick={() => setOpen(!open)} className="flex min-w-0 flex-1 items-center gap-(--s3) self-stretch text-start outline-none focus-visible:ring-2 focus-visible:ring-(--accent)">
          {goal ? (
            <>
              {/* Parked: what stopped it comes first, because that is what you act on. */}
              {parked && <span className={`shrink-0 font-medium ${tone}`}>{goalTitle(goal)}{goal.state === "met" ? ` in ${minutes(goalElapsedMs(goal, now))}` : goal.last_reason && goal.state !== "blocked" ? ` · ${goal.last_reason}` : ""}</span>}
              <Pending pending={pending} className={`min-w-0 flex-1 truncate ${parked ? "text-(--fg2)" : ""}`}>{goal.objective}</Pending>
              {plan.length > 0 && <span className="shrink-0 tabular-nums text-(--fg3)">{done} of {plan.length}</span>}
            </>
          ) : (
            <>
              <span className="shrink-0 font-semibold text-(--text)">Plan {done} of {plan.length}</span>
              <span className="min-w-0 flex-1 truncate">{step?.content}</span>
            </>
          )}
        </button>
        {primary}
        {goal && !readOnly && (
          <Menu>
            <MenuTrigger render={<button type="button" aria-label="Goal actions" className="min-h-(--ctl) shrink-0 font-semibold text-(--text)" />}>More</MenuTrigger>
            <MenuContent align="end">
              {goal.state === "active" && <MenuItem data-ui="goal.pause" onClick={() => onAction("pause")}>Pause</MenuItem>}
              {goal.state === "limited" ? (
                <MenuItem data-ui="goal.raise-limit" onClick={onEdit}>Raise limit…</MenuItem>
              ) : (
                <MenuItem data-ui="goal.edit" onClick={onEdit}>Edit…</MenuItem>
              )}
              <MenuItem data-ui="goal.clear" onClick={() => onAction("clear")}>Clear</MenuItem>
            </MenuContent>
          </Menu>
        )}
      </div>
      {open && goal && (
        <div className="flex w-full max-w-(--measure) flex-col gap-(--s2) py-(--s3)">
          <p className="whitespace-pre-wrap text-(--fg) [overflow-wrap:anywhere]">{goal.objective}</p>
          {goal.checks && <p className="text-(--fg2)"><span className="text-(--fg3)">Done when: </span>{goal.checks}</p>}
          {goal.last_reason && <p className="text-(--fg2)"><span className="text-(--fg3)">Last check: </span>{goal.last_reason}</p>}
          <p className="text-(--fg3)">{[minutes(goalElapsedMs(goal, now)) + " active", goal.turns && `${goal.turns} turns`, ...Object.entries(goal.limits ?? {}).filter(([, value]) => value).map(([key, value]) => `limit ${key === "cost_usd" ? `$${value}` : `${value} ${key}`}`)].filter(Boolean).join(" · ")}</p>
        </div>
      )}
      {open && plan.length > 0 && (
        <ol className="flex w-full max-w-(--measure) flex-col py-(--s2)">
          {plan.map((entry, index) => {
            const completed = entry.status === "completed"
            const active = entry.status === "in_progress"
            const label = completed ? "Completed" : active ? "In progress" : "Pending"
            return (
              <li
                key={entry.id ?? index}
                aria-label={`${label}: ${entry.content ?? "Plan step"}`}
                className={`flex min-h-(--row-h) items-center gap-(--s3) text-(length:--fs-sm) ${completed ? "text-(--fg3) line-through" : active ? "font-medium text-(--fg)" : "text-(--fg2)"}`}
              >
                <span className="min-w-0">{entry.content}</span>
              </li>
            )
          })}
        </ol>
      )}
    </section>
  )
}
