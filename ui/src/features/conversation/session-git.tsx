import { useState, type ReactNode } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Section } from "@/components/kit/data"
import { Pending } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { api, ApiError, errorText, routeMissing, traceOf } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { plural } from "@/lib/format"
import { hud, useCopied } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { pullRequestStoragePrefix } from "@/lib/persist"
import { sessionGitQuery, type SessionGit } from "@/features/sessions/git"

const gitPath = (sessionId: string, action: string): `/api/${string}` => `/api/sessions/${encodeURIComponent(sessionId)}/git/${action}`

// The session's branch, how far it is from its base, and its pull request.
export function useSessionGit(machine: string, sessionId: string, info: SessionInfo | undefined, offline: boolean) {
  const summary = useQuery({ ...sessionGitQuery(machine, sessionId), enabled: !offline && Boolean(info?.directory) })
  const details = useQuery({ ...sessionGitQuery(machine, sessionId, true), enabled: false, retry: false })
  return { git: summary.data?.deferred ? details.data : summary.data, canLoad: !offline && Boolean(summary.data?.deferred), details }
}

// "⑂ ap/replay-offset ↑2", for the toolbar subtitle.
export function branchLine(git?: SessionGit): string | undefined {
  if (git?.removed) return "Worktree removed"
  if (!git?.available || !git.branch) return undefined
  const ahead = git.ahead > 0 ? ` ↑${git.ahead}` : ""
  return `⑂ ${git.branch}${ahead}`
}

function useGitRefresh(machine: string, sessionId: string) {
  const queryClient = useQueryClient()
  return () => {
    void queryClient.invalidateQueries({ queryKey: sessionGitQuery(machine, sessionId).queryKey })
    const details = sessionGitQuery(machine, sessionId, true)
    if (queryClient.getQueryData(details.queryKey)) {
      void queryClient.prefetchQuery({ ...details, staleTime: 0, retry: false })
    }
  }
}

type PullRequestLink = { url: string; created: boolean }

function pullRequestLink(raw: { url?: string; created: boolean } | null): PullRequestLink | undefined {
  if (raw?.url && /^https?:\/\//i.test(raw.url)) return { url: raw.url, created: raw.created }
}

export function usePullRequest(machine: string, sessionId: string, branch?: string) {
  const queryClient = useQueryClient()
  const queryKey = ["pull-request-link", machine, sessionId, branch] as const
  const storageKey = `${pullRequestStoragePrefix}${JSON.stringify(queryKey)}`
  const { data: link } = useQuery<PullRequestLink>({
    queryKey,
    enabled: false,
    initialData: () => {
      if (!branch) return undefined
      try {
        return pullRequestLink(JSON.parse(String(localStorage.getItem(storageKey))))
      } catch {
        return undefined
      }
    },
  })
  const refresh = useGitRefresh(machine, sessionId)
  const pr = useIntent<void, { url?: string; created: boolean }>({
    scope: { id: `git:${machine}:${sessionId}` },
    request: () => api(gitPath(sessionId, "pr"), { machine, method: "POST", body: {} }),
    accepted: (result) => {
      const next = pullRequestLink(result)
      if (next) {
        queryClient.setQueryData(queryKey, next)
        try {
          localStorage.setItem(storageKey, JSON.stringify(next))
        } catch {
          // The link still works while this tab is open.
        }
      }
      refresh()
      hud.success(result.created ? "Pull request created" : "Branch pushed")
    },
    failed: (error, _, retry) => hud.error(`Couldn't create the pull request. ${errorText(error)}`, routeMissing(error) ? undefined : retry, error),
  })
  return { ...pr, link }
}

export function PullRequestConfirmation({ branch, onConfirm }: { branch: string; onConfirm: () => void }) {
  return (
    <ConfirmAlertContent
      title="Create pull request?"
      description={`Pushes branch ${branch} to origin. Once pushed, you can open the pull request or finish creating it on GitHub.`}
      destructive={false}
      destructiveLabel="Create pull request"
      onConfirm={onConfirm}
    />
  )
}

function useGitActions(machine: string, sessionId: string) {
  const refresh = useGitRefresh(machine, sessionId)
  const commit = useIntent({
    scope: { id: `git:${machine}:${sessionId}` },
    request: (message: string) => api<{ commit: string }>(gitPath(sessionId, "commit"), { machine, method: "POST", body: { message } }),
    accepted: () => {
      hud.success("Committed")
      refresh()
    },
    failed: (error, _, retry) => hud.error(`Couldn't commit. ${errorText(error)}`, routeMissing(error) ? undefined : retry, error),
  })
  const merge = useIntent<void, { merged: boolean }>({
    scope: { id: `git:${machine}:${sessionId}` },
    request: () => api(gitPath(sessionId, "merge"), { machine, method: "POST", body: {} }),
    accepted: () => {
      hud.success("Merged into the main folder")
      refresh()
    },
    failed: (error, _, retry) => hud.error(`Couldn't merge. ${errorText(error)}`, routeMissing(error) ? undefined : retry, error),
  })
  return { commit, merge }
}

// The chat's ⋯ menu: the caller's items (Terminal), then Commit… and the pull request for a worktree session.
export function ChatActionsMenu({ machine, sessionId, info, git, readOnly, children }: { machine: string; sessionId: string; info?: SessionInfo; git?: SessionGit; readOnly?: boolean; children?: ReactNode }) {
  const [committing, setCommitting] = useState(false)
  const [confirmPR, setConfirmPR] = useState(false)
  const actions = useGitActions(machine, sessionId)
  const pr = usePullRequest(machine, sessionId, git?.branch)
  const worktree = git?.worktree && git.available ? git : undefined
  if (!worktree && !children) return null
  const changed = worktree ? worktree.dirty + worktree.untracked : 0
  const openPR = worktree?.pr?.state === "OPEN" ? worktree.pr : undefined
  const link = openPR?.url ?? pr.link?.url
  return (
    <>
      <Menu>
        <MenuTrigger render={<button type="button" aria-label="Chat actions" className="min-h-(--ctl) shrink-0 cursor-pointer text-(length:--t-small) font-bold text-(--text) hover:bg-(--press)">More</button>} />
        <MenuContent align="end">
          {children}
          {worktree && (
            <>
              <MenuItem data-ui="toolbar.commit" disabled={readOnly || changed === 0} onClick={() => setCommitting(true)}>
                <Pending pending={actions.commit.isPending}>{changed === 0 ? "Nothing to commit" : "Commit…"}</Pending>
              </MenuItem>
              {link ? (
                <MenuItem data-ui="toolbar.pull-request" render={<a href={link} target="_blank" rel="noreferrer" />}>
                  {openPR ? `Pull request #${openPR.number}` : pr.link?.created ? "Open pull request" : "Open GitHub compare"}
                </MenuItem>
              ) : (
                <MenuItem data-ui="toolbar.pull-request" disabled={readOnly || !worktree.branch || worktree.ahead === 0} onClick={() => setConfirmPR(true)}>
                  <Pending pending={pr.isPending}>Create pull request…</Pending>
                </MenuItem>
              )}
            </>
          )}
        </MenuContent>
      </Menu>
      {worktree && (
        <>
          <ConfirmAlert open={confirmPR} onOpenChange={setConfirmPR}>
            {confirmPR && <PullRequestConfirmation branch={worktree.branch} onConfirm={() => { setConfirmPR(false); if (!pr.isPending) pr.mutate() }} />}
          </ConfirmAlert>
          <Sheet open={committing} onOpenChange={setCommitting}>
            {committing && <CommitSheet initial={actions.commit.isError ? actions.commit.input ?? "" : info?.name || info?.title || ""} changed={changed} branch={worktree.branch} commit={actions.commit} onDone={() => setCommitting(false)} />}
          </Sheet>
        </>
      )}
    </>
  )
}

function CommitSheet({ initial, changed, branch, commit, onDone }: { initial: string; changed: number; branch: string; commit: ReturnType<typeof useGitActions>["commit"]; onDone: () => void }) {
  const [message, setMessage] = useState(initial)
  return (
    <SheetContent>
      <form
        className="contents"
        onSubmit={(event) => {
          event.preventDefault()
          if (!message.trim()) return
          if (!commit.isPending || message !== commit.input) commit.mutate(message)
          onDone()
        }}
      >
        <SheetTitle>Commit {plural(changed, "file")}</SheetTitle>
        <SheetDescription>Stages every change in the worktree and commits it on {branch}.</SheetDescription>
        <textarea
          aria-label="Commit message"
          value={message}
          onChange={(event) => setMessage(event.target.value)}
          rows={4}
          autoFocus
          className="w-full resize-y  border-[0.5px] border-(--sep) bg-(--field) px-(--s3) py-(--s2) text-(length:--fs) outline-none focus:ring-2 focus:ring-(--accent-soft)"
        />
        <SheetActions>
          <Button type="submit" variant="primary" disabled={!message.trim()}>
            Commit
          </Button>
        </SheetActions>
      </form>
    </SheetContent>
  )
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 items-baseline justify-between gap-(--s4)">
      <dt className="shrink-0 text-(--fg2)">{label}</dt>
      <dd className="min-w-0 truncate text-right" title={typeof children === "string" ? children : undefined}>{children}</dd>
    </div>
  )
}

function checksWords(git: SessionGit): string {
  const checks = git.pr?.checks
  if (!git.pr) return git.gh ? "Run after the PR opens" : "Install gh to see checks"
  if (!checks || checks.total === 0) return "None"
  if (checks.failed > 0) return `${checks.failed} failed of ${checks.total}`
  if (checks.pending > 0) return `${checks.pending} running of ${checks.total}`
  return `All ${checks.total} passed`
}

// The inspector's Branch section.
export function GitInspectorSections({
  machine,
  sessionId,
  git,
  readOnly,
  onAskRebase,
}: {
  machine: string
  sessionId: string
  git?: SessionGit
  readOnly?: boolean
  onAskRebase: (text: string) => void
}) {
  const actions = useGitActions(machine, sessionId)
  const pr = usePullRequest(machine, sessionId, git?.branch)
  const [merging, setMerging] = useState(false)
  const [pathCopied, copyPath] = useCopied()
  if (!git || (!git.available && !git.parked && (!git.removed || !git.worktree))) return null
  const conflict = actions.merge.error instanceof ApiError && actions.merge.error.status === 409 && /conflict/i.test(actions.merge.error.message)
  const changed = git.dirty + git.untracked
  const prState = git.pr ? (
    <a href={git.pr.url} target="_blank" rel="noreferrer" className="text-(--accent) hover:underline">#{git.pr.number} {git.pr.state.toLowerCase()} · {checksWords(git)}</a>
  ) : pr.link ? (
    <a href={pr.link.url} target="_blank" rel="noreferrer" className="text-(--accent) hover:underline" aria-label="Open saved branch review link">{pr.link.created ? "Open pull request" : "Open GitHub compare"}</a>
  ) : "No pull request"
  // Copy path and Merge are rare, so they sit in the section's ⋯ menu; Commit and the pull request are in the chat's.
  const live = git.worktree && git.path && !git.removed && !git.parked
  return (
    <Section title="Branch" action={live ? (
      <Menu>
        <MenuTrigger render={<RowMoreButton aria-label="Branch actions" className="opacity-100" />} />
        <MenuContent align="end">
          <MenuItem data-ui="panel.copy-path" closeOnClick={false} onClick={() => copyPath(git.path ?? "")}>{pathCopied ? "Copied" : "Copy path"}</MenuItem>
          <MenuItem data-ui="panel.merge" disabled={readOnly || git.ahead === 0} onClick={() => setMerging(true)}><Pending pending={actions.merge.isPending}>Merge into {git.base || "main"}…</Pending></MenuItem>
        </MenuContent>
      </Menu>
    ) : undefined}>
      {git.removed ? (
        <p className="text-(--fg2)">Worktree removed. The chat stays readable.</p>
      ) : git.parked ? (
        <>
          <dl className="flex flex-col gap-(--s2)">
            <Row label="Worktree">{git.branch || "detached"}{git.base ? ` → ${git.base}` : ""}</Row>
            <Row label="State">{["Parked", git.ahead > 0 && `${git.ahead} ahead`, git.dirty + git.untracked > 0 && plural(git.dirty + git.untracked, "changed file")].filter(Boolean).join(" · ")}</Row>
          </dl>
          <p className="mt-(--s2) text-(length:--fs-sm) text-(--fg3)">Restored when you send.</p>
        </>
      ) : (
        <>
          <dl className="flex flex-col gap-(--s2)">
            <Row label={git.worktree ? "Worktree" : "Branch"}>{git.branch || "detached"}{git.base ? ` → ${git.base}` : ""}</Row>
            <Row label="State">{[git.ahead > 0 && `${git.ahead} ahead`, git.behind > 0 && `${git.behind} behind`, changed > 0 ? plural(changed, "changed file") : "clean", git.merged && git.ahead === 0 && "merged"].filter(Boolean).join(" · ")}</Row>
            {git.branch && <Row label="Review">{prState}</Row>}
          </dl>
          {actions.merge.error && (
            <div className="mt-(--s2) flex flex-col gap-(--s2)">
              <FieldError>{errorText(actions.merge.error, "Couldn't merge.")}{traceOf(actions.merge.error) && <> · Trace <code>{traceOf(actions.merge.error)}</code></>}</FieldError>
              {conflict && !readOnly && (
                <Button type="button" size="sm" className="self-start" data-ui="panel.rebase" onClick={() => onAskRebase(`Rebase this branch (${git.branch}) onto ${git.base || "the main folder's branch"} and resolve the conflicts, then commit.`)}>
                  Ask the agent to rebase
                </Button>
              )}
            </div>
          )}
          <ConfirmAlert open={merging} onOpenChange={setMerging}>
            {merging && (
              <ConfirmAlertContent
                title={`Merge ${git.branch} into ${git.base || "main"}?`}
                description={`Creates a merge commit in the main folder with ${plural(git.ahead, "commit")}. Refused if the main folder has uncommitted changes.`}
                destructiveLabel="Merge"
                destructive={false}
                onConfirm={() => {
                  setMerging(false)
                  if (!actions.merge.isPending) actions.merge.mutate()
                }}
              />
            )}
          </ConfirmAlert>
        </>
      )}
    </Section>
  )
}
