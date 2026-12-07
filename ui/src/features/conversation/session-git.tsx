import { useState, type ReactNode } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Ellipsis, GitCommitHorizontal, GitPullRequest } from "lucide-react"
import { Section } from "@/components/kit/data"
import { FieldError } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { api, ApiError, errorText, routeMissing } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { plural } from "@/lib/format"
import { hud, useCopied } from "@/lib/hud"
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
  const pr = useMutation({
    mutationFn: () => api<{ url?: string; created: boolean }>(gitPath(sessionId, "pr"), { machine, method: "POST", body: {} }),
    onSuccess: (result) => {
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
    onError: (error) => hud.error(errorText(error, "Couldn't create the pull request."), routeMissing(error) ? undefined : () => pr.mutate()),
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
  const commit = useMutation({
    mutationFn: (message: string) => api<{ commit: string }>(gitPath(sessionId, "commit"), { machine, method: "POST", body: { message } }),
    onSuccess: () => {
      hud.success("Committed")
      refresh()
    },
  })
  const merge = useMutation({
    mutationFn: () => api<{ merged: boolean }>(gitPath(sessionId, "merge"), { machine, method: "POST", body: {} }),
    onSuccess: () => {
      hud.success("Merged into the main folder")
      refresh()
    },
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
        <MenuTrigger render={<Button type="button" variant="ghost" size="icon" aria-label="Chat actions"><Ellipsis aria-hidden /></Button>} />
        <MenuContent align="end">
          {children}
          {worktree && (
            <>
              <MenuItem icon={<GitCommitHorizontal />} data-ui="toolbar.commit" disabled={readOnly || changed === 0} onClick={() => setCommitting(true)}>
                {changed === 0 ? "Nothing to commit" : "Commit…"}
              </MenuItem>
              {link ? (
                <MenuItem icon={<GitPullRequest />} data-ui="toolbar.pull-request" onClick={() => window.open(link, "_blank", "noopener,noreferrer")}>
                  {openPR ? `Pull request #${openPR.number}` : pr.link?.created ? "Open pull request" : "Open GitHub compare"}
                </MenuItem>
              ) : (
                <MenuItem icon={<GitPullRequest />} data-ui="toolbar.pull-request" disabled={readOnly || pr.isPending || !worktree.branch || worktree.ahead === 0} onClick={() => setConfirmPR(true)}>
                  {pr.isPending ? "Pushing…" : "Create pull request…"}
                </MenuItem>
              )}
            </>
          )}
        </MenuContent>
      </Menu>
      {worktree && (
        <>
          <ConfirmAlert open={confirmPR} onOpenChange={setConfirmPR}>
            {confirmPR && <PullRequestConfirmation branch={worktree.branch} onConfirm={() => { setConfirmPR(false); pr.mutate() }} />}
          </ConfirmAlert>
          <Sheet open={committing} onOpenChange={setCommitting}>
            {committing && <CommitSheet initial={info?.name || info?.title || ""} changed={changed} branch={worktree.branch} commit={actions.commit} onDone={() => setCommitting(false)} />}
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
          commit.mutate(message, { onSuccess: onDone })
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
          className="w-full resize-y rounded-(--r-ctl) border-[0.5px] border-(--sep) bg-(--field) px-(--s3) py-(--s2) text-(length:--fs) outline-none focus:ring-2 focus:ring-(--accent-soft)"
        />
        {commit.error && <FieldError>{errorText(commit.error, "Couldn't commit.")}</FieldError>}
        <SheetActions>
          <Button type="submit" variant="primary" disabled={!message.trim() || commit.isPending}>
            {commit.isPending ? "Committing…" : "Commit"}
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
          <MenuItem data-ui="panel.merge" disabled={readOnly || git.ahead === 0 || actions.merge.isPending} onClick={() => setMerging(true)}>Merge into {git.base || "main"}…</MenuItem>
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
              <FieldError>{errorText(actions.merge.error, "Couldn't merge.")}</FieldError>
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
                  actions.merge.mutate()
                }}
              />
            )}
          </ConfirmAlert>
        </>
      )}
    </Section>
  )
}
