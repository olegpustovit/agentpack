import { ApiError, errorText, LOCAL, traceOf } from "@/lib/api"
import { useState, type FormEvent } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Banner, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { useMachines, useReplicatedQueries } from "@/features/machines/queries"
import { projectsQuery, sessionsQuery } from "@/features/sessions/queries"
import type { Draft } from "@/lib/api-types"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { affectedAgentLabels, canApplyDraft } from "./install-state"
import type { LibraryInput } from "./package-model"
import { applyDraft, discardDraft, reviewDraft, type DraftReview } from "./package-mutations"
import { draftsQuery } from "./package-queries"
import { DiffList } from "./package-diff"
import { useLibrary } from "./use-library"

function describeDraft(draft: Draft, inputs: LibraryInput[]): { title: string; status: "Ready" | "Offline" | "Needs attention" } {
  let title = draft.item
  if (draft.pack_id) {
    let packName = ""
    let revLabel = ""
    for (const input of inputs) {
      const entry = input.agentpacks.find((item) => item.agentpack.id === draft.pack_id)
      if (!entry) continue
      packName = packName || entry.agentpack.name
      if (draft.revision) {
        const rev = (entry.revisions ?? []).find((item) => item.id === draft.revision)
        if (rev?.label) revLabel = rev.label
      }
    }
    const displayName = packName || draft.pack_id
    title = revLabel ? `Restore ${displayName} · ${revLabel}` : `Restore ${displayName}`
  }
  const input = inputs.find((entry) => entry.machine.id === draft.node)
  if (!input || input.machine.online === false) return { title, status: "Offline" }
  const project = input.projects.find((entry) => entry.directory === draft.directory)
  if (draft.needed_holder || !project?.available || Boolean(project.error)) {
    return { title, status: "Needs attention" }
  }
  return { title, status: "Ready" }
}

// Pending changes saved while a machine or folder was unreachable. Listed above the session list.
export function PendingInstalls() {
  const drafts = useQuery(draftsQuery)
  const machines = useMachines()
  const { inputs } = useLibrary()
  const [reviewing, setReviewing] = useState<Draft>()
  const [discarding, setDiscarding] = useState<Draft>()
  const queryClient = useQueryClient()
  const discard = useIntent({
    apply: (id: string) => {
      void queryClient.cancelQueries({ queryKey: draftsQuery.queryKey })
      setDiscarding(undefined)
      const removed = queryClient.getQueryData(draftsQuery.queryKey)?.find((draft) => draft.id === id)
      queryClient.setQueryData(draftsQuery.queryKey, (drafts) => drafts?.filter((draft) => draft.id !== id))
      return () => { if (removed) queryClient.setQueryData(draftsQuery.queryKey, (drafts) => [...(drafts ?? []), removed]) }
    },
    request: (id: string) => discardDraft(id),
    accepted: async () => {
      await queryClient.invalidateQueries({ queryKey: draftsQuery.queryKey })
      hud.success("Pending change discarded")
    },
    failed: (error, _, retry) => hud.error("Couldn't discard the pending change: " + errorText(error), retry, error),
  })

  if (drafts.error) return <Banner tone="danger">Couldn't load pending changes. <button type="button" onClick={() => void drafts.refetch()}>Retry</button>{traceOf(drafts.error) && <> · Trace {traceOf(drafts.error)}</>}</Banner>
  const list = drafts.data ?? []
  if (list.length === 0) return null

  const reviewingInfo = reviewing ? describeDraft(reviewing, inputs) : undefined
  const discardingInfo = discarding ? describeDraft(discarding, inputs) : undefined

  return (
    <section aria-label="Pending changes" className="flex flex-col">
      <h2 className="flex items-center justify-between px-(--s3) pt-(--s2) text-(length:--fs-sm) font-medium text-(--fg2)">
        <span>{`Pending changes (${list.length})`}</span>
      </h2>
      <p className="px-(--s3) pb-(--s2) text-(length:--fs-xs) text-(--fg3)">Reconnecting never applies a draft.</p>
      {list.map((draft) => {
        const machineName = machines.find((machine) => machine.id === draft.node)?.name ?? draft.node
        const { title, status } = describeDraft(draft, inputs)
        const cachedReview = queryClient.getQueryData<DraftReview>(["drafts", draft.id, "review"])
        const displayStatus = cachedReview && (!canApplyDraft(cachedReview) || !cachedReview.pins_match) && status !== "Offline" ? "Needs attention" : status
        return (
          <div key={draft.id} className="flex flex-wrap items-center gap-(--s2) px-(--s3) py-(--s2)">
            <div className="flex min-w-0 flex-1 flex-col">
              <span className="break-words font-medium">{title}</span>
              <span className="break-all text-(length:--fs-xs) text-(--fg2)" title={draft.directory}>{`${machineName} · ${draft.directory}`}</span>
              <span className="text-(length:--fs-xs) text-(--fg2)">
                {displayStatus}
                {draft.reason ? ` · ${draft.reason}` : ""}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-(--s1)">
              <Button type="button" variant="ghost" size="sm" onClick={() => setReviewing(draft)}>
                Review again
              </Button>
              <Button type="button" variant="ghost" size="sm" onClick={() => setDiscarding(draft)}>
                Discard
              </Button>
            </div>
          </div>
        )
      })}
      <Sheet open={reviewing !== undefined} onOpenChange={(open) => !open && setReviewing(undefined)}>
        <SheetContent>
          {reviewing && (
            <DraftReviewForm
              draft={reviewing}
              title={reviewingInfo?.title ?? reviewing.item}
              machineName={machines.find((machine) => machine.id === reviewing.node)?.name ?? reviewing.node}
              onDone={() => setReviewing(undefined)}
            />
          )}
        </SheetContent>
      </Sheet>
      <ConfirmAlert open={discarding !== undefined} onOpenChange={(open) => !open && setDiscarding(undefined)}>
        {discarding && (
          <ConfirmAlertContent
            title={`Discard the pending change for ${discardingInfo?.title ?? discarding.item}?`}
            description="Nothing is installed or restored. Save it again from the install or restore sheet."
            destructiveLabel="Discard"
            onConfirm={() => discard.mutate(discarding.id)}
          />
        )}
      </ConfirmAlert>
    </section>
  )
}

// Confirmation is bound to the exact reviewed diff: if a recheck sees a different diff, require confirming again.
function DraftReviewForm({ draft, title, machineName, onDone }: { draft: Draft; title: string; machineName: string; onDone: () => void }) {
  const queryClient = useQueryClient()
  const [restart, setRestart] = useState(false)
  const [changedSinceReview, setChangedSinceReview] = useState(false)
  const review = useQuery({
    queryKey: ["drafts", draft.id, "review"],
    queryFn: () => reviewDraft(draft.id),
    gcTime: 0,
    staleTime: "static",
  })

  const current = review.data
  const activeDigest = current?.diff?.preview_digest

  async function recheck() {
    const fresh = await review.refetch({ cancelRefetch: false })
    if (!fresh.isError) setChangedSinceReview(activeDigest !== undefined && fresh.data?.diff?.preview_digest !== activeDigest)
  }

  const apply = useIntent({
    request: async ({ restart, digest }: { restart: boolean; digest: string }) => {
      const { data: fresh } = await review.refetch({ cancelRefetch: false, throwOnError: true })
      if (fresh?.diff?.preview_digest !== digest) {
        setChangedSinceReview(true)
        return "changed" as const
      }
      if (!canApplyDraft(fresh)) {
        throw new Error(fresh.reason || "This pending change can't be applied now. Review the destination again.")
      }
      try {
        await applyDraft(draft, restart, digest)
        return "applied" as const
      } catch (error) {
        if (error instanceof ApiError && error.status === 409) {
          setChangedSinceReview(true)
          await review.refetch()
          return "changed" as const
        }
        throw error
      }
    },
    accepted: async (outcome) => {
      if (outcome === "changed") return
      await queryClient.invalidateQueries({ queryKey: draftsQuery.queryKey })
      await queryClient.invalidateQueries({ queryKey: projectsQuery(draft.node).queryKey })
      hud.success(draft.pack_id ? "Agentpack restored" : "Package installed")
      onDone()
    },
    failed: (error, _, retry) => hud.error(`Couldn't apply the pending change. ${errorText(error)}`, retry, error),
  })

  const ready = current !== undefined && !review.isError && canApplyDraft(current)
  const needsUpdate = current?.ready === true && !activeDigest
  const label = draft.pack_id ? "Restore" : "Install"
  const reviewTrace = traceOf(review.error)

  function submit(event: FormEvent) {
    event.preventDefault()
    if (ready && activeDigest && !apply.isPending) apply.mutate({ restart, digest: activeDigest })
  }

  return (
    <form onSubmit={submit} className="contents">
      <SheetTitle>{current && !ready ? "Draft needs attention" : "Review pending change"}</SheetTitle>
      <SheetDescription>{`${title} · ${machineName} · ${draft.directory}`}</SheetDescription>
      {changedSinceReview && (
        <Banner tone="warn">Changed since you reviewed. Check the updated changes below and confirm again.</Banner>
      )}
      {review.isPending && <RowSkeleton lines={2} className="motion-safe:opacity-0 motion-safe:[animation:pane-loading_.2s_.3s_forwards]" />}
      {current?.ready && !current.pins_match ? (
        <Banner tone="warn">Destination pins changed since the draft was saved. Review the current changes below.</Banner>
      ) : current && (
        <p className={ready ? "text-(length:--fs-sm) text-(--fg2)" : "text-(length:--fs-sm) text-(--danger)"}>{current.reason || draft.reason}</p>
      )}
      {needsUpdate && <Banner tone="warn">Needs update. Update the destination gateway to apply this draft.</Banner>}
      {current?.diff && <DiffList diff={current.diff} />}
      {ready && draft.pack_id && (
        <RestoreRestartChoice machine={draft.node} directory={draft.directory} restart={restart} onChange={setRestart} />
      )}
      {ready && !draft.pack_id && (
        <label className="flex min-h-6 items-center gap-(--s3) text-(length:--fs-sm) max-[760px]:min-h-11">
          <Checkbox checked={restart} onCheckedChange={setRestart} />
          Restart affected agents after install
        </label>
      )}
      {review.error && <FieldError>Couldn't check this pending change. {errorText(review.error)}{reviewTrace && <> · Trace <code>{reviewTrace}</code></>}</FieldError>}
      {apply.isPending && <Working label={draft.pack_id ? "Restoring agentpack" : "Installing package"} since={apply.submittedAt} />}
      <SheetActions>
        <Button type="button" onClick={() => void recheck()}>
          {review.isError ? "Retry" : "Review again"}
        </Button>
        <Button type="submit" variant="primary" disabled={!ready}>
          <Pending pending={apply.isPending}>{changedSinceReview ? `Confirm ${label.toLowerCase()}` : label}</Pending>
        </Button>
      </SheetActions>
    </form>
  )
}

function RestoreRestartChoice({
  machine, directory, restart, onChange,
}: {
  machine: string
  directory: string
  restart: boolean
  onChange: (restart: boolean) => void
}) {
  const sessions = useReplicatedQueries(sessionsQuery)
  const queryClient = useQueryClient()
  const target = sessions.byMachine[machine]
  const agents = affectedAgentLabels(target?.data ?? [], directory)
  const checking = target?.pending ?? sessions.firstLoadPending
  const error = target?.error ?? sessions.errors[LOCAL]
  const trace = traceOf(error)
  return (
    <div className="flex min-w-0 flex-col gap-(--s2) text-(length:--fs-sm)">
      {agents.length > 0 && (
        <section aria-label="Affected sessions">
          <h3 className="font-medium">Affected sessions</h3>
          <ul className="list-inside list-disc break-words text-(--fg2)">
            {agents.map((agent, index) => <li key={`${agent}-${index}`}>{agent}</li>)}
          </ul>
        </section>
      )}
      {checking && !target?.data && <RowSkeleton className="motion-safe:opacity-0 motion-safe:[animation:pane-loading_.2s_.3s_forwards]" />}
      {error && <div className="flex flex-wrap items-center gap-(--s2)">
        <FieldError>Couldn't check affected sessions. {errorText(error)}{trace && <> · Trace <code>{trace}</code></>}</FieldError>
        <Button type="button" size="sm" onClick={() => void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })}>Retry</Button>
      </div>}
      <label className="flex min-h-6 items-center gap-(--s3) max-[760px]:min-h-11">
        <Checkbox checked={restart} onCheckedChange={onChange} />
        Restart affected agents after restore
      </label>
    </div>
  )
}
