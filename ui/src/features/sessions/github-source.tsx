import { useDeferredValue, useState } from "react"
import { useQueries, useQuery } from "@tanstack/react-query"
import { resolvedQuery } from "@/features/git-identities/model"
import type { Machine } from "@/features/machines/queries"
import { api, routeMissing, traceOf } from "@/lib/api"
import { array, boolean, object, optional, string } from "@/lib/validate"

import { cn } from "@/lib/utils"
import { Picker } from "./picker"
import { meta, quiet } from "./galley"

export type GithubAccount = { id: string; login: string; name: string; owners: string[] }
export type GithubRepo = {
  owner: string
  name: string
  private: boolean
  default_branch: string
  clone_url: string
  pushed_at: string
}

export type GithubListedRepo = GithubRepo & { accounts: string[] }

export function readGithubAccounts(body: unknown): GithubAccount[] {
  const root = object(body, "github accounts")
  return array(root.accounts, "github accounts.accounts").map((item, index) => {
    const row = object(item, `github accounts.accounts[${index}]`)
    return {
      id: string(row.id, `github accounts.accounts[${index}].id`),
      login: string(row.login, `github accounts.accounts[${index}].login`),
      name: optional(row.name, `github accounts.accounts[${index}].name`, string) ?? "",
      owners: array(row.owners, `github accounts.accounts[${index}].owners`).map((owner, ownerIndex) =>
        string(owner, `github accounts.accounts[${index}].owners[${ownerIndex}]`),
      ),
    }
  })
}

export function readGithubRepos(body: unknown): { repos: GithubRepo[]; next?: string } {
  const root = object(body, "github repos")
  return {
    repos: array(root.repos, "github repos.repos").map((item, index) => {
      const row = object(item, `github repos.repos[${index}]`)
      return {
        owner: string(row.owner, `github repos.repos[${index}].owner`),
        name: string(row.name, `github repos.repos[${index}].name`),
        private: boolean(row.private, `github repos.repos[${index}].private`),
        default_branch: string(row.default_branch, `github repos.repos[${index}].default_branch`),
        clone_url: string(row.clone_url, `github repos.repos[${index}].clone_url`),
        pushed_at: string(row.pushed_at, `github repos.repos[${index}].pushed_at`),
      }
    }),
    next: optional(root.next, "github repos.next", string),
  }
}

export function readGithubBranches(body: unknown): { branches: string[]; default_branch: string } {
  const root = object(body, "github branches")
  return {
    branches: array(root.branches, "github branches.branches").map((item, index) =>
      string(item, `github branches.branches[${index}]`),
    ),
    default_branch: string(root.default_branch, "github branches.default_branch"),
  }
}

export function readGithubCheckout(body: unknown): { path: string; reuse: boolean } {
  const root = object(body, "github checkout")
  return {
    path: string(root.path, "github checkout.path"),
    reuse: boolean(root.reuse, "github checkout.reuse"),
  }
}

export function repoKey(repo: Pick<GithubRepo, "owner" | "name">) {
  return `${repo.owner}/${repo.name}`.toLowerCase()
}

export function githubStartLabel(reuse?: boolean) {
  return reuse === false ? "Clone and start chat" : "Start chat"
}

export function githubNote(reuse: boolean, machineName: string, login: string) {
  return reuse
    ? `Uses the existing checkout on ${machineName}. Choosing a different branch opens a worktree.`
    : `Clones on ${machineName} as @${login}.`
}

export function mergeGithubRepos(pages: { account: string; repos: GithubRepo[]; next?: string }[]) {
  const byKey = new Map<string, GithubListedRepo>()
  let next = false
  for (const page of pages) {
    if (page.next) next = true
    for (const repo of page.repos) {
      const key = repoKey(repo)
      const hit = byKey.get(key)
      if (hit) {
        if (!hit.accounts.includes(page.account)) hit.accounts.push(page.account)
        continue
      }
      byKey.set(key, { ...repo, accounts: [page.account] })
    }
  }
  return {
    repos: [...byKey.values()].sort((a, b) => Date.parse(b.pushed_at) - Date.parse(a.pushed_at) || repoKey(a).localeCompare(repoKey(b))),
    next,
  }
}

export function filterGithubRepos(
  repos: GithubListedRepo[],
  opts: { query: string; excludeOrigins: Set<string>; emptyLimit?: number },
) {
  const visible = repos.filter((repo) => !opts.excludeOrigins.has(`github.com/${repoKey(repo)}`))
  if (!opts.query.trim()) return visible.slice(0, opts.emptyLimit ?? 5)
  return visible
}

export function useGithubAccounts() {
  const query = useQuery({
    queryKey: ["github", "accounts"],
    queryFn: async () => readGithubAccounts(await api<unknown>("/api/github/accounts")),
    staleTime: 60 * 1000,
    retry: false,
  })
  return {
    accounts: query.data ?? [],
    needsUpdate: routeMissing(query.error),
  }
}

export function useGithubRepoSearch(opts: {
  enabled: boolean
  accounts: GithubAccount[]
  query: string
  excludeOrigins: Set<string>
}) {
  const deferredQuery = useDeferredValue(opts.query.trim())
  const pages = useQueries({
    queries: opts.accounts.map((account) => ({
      queryKey: ["github", "repos", account.id, deferredQuery],
      queryFn: async () => ({
        account: account.id,
        ...readGithubRepos(await api<unknown>("/api/github/repos", {
          query: { account: account.id, ...(deferredQuery && { q: deferredQuery }) },
        })),
      }),
      enabled: opts.enabled && opts.accounts.length > 0,
      staleTime: 60 * 1000,
      retry: false,
    })),
  })
  const merged = mergeGithubRepos(
    pages.flatMap((page) => page.data ? [page.data] : []),
  )
  const matched = filterGithubRepos(merged.repos, {
    query: deferredQuery,
    excludeOrigins: opts.excludeOrigins,
    emptyLimit: Number.POSITIVE_INFINITY,
  })
  const repos = deferredQuery ? matched : matched.slice(0, 5)
  return {
    repos,
    byOrigin: new Map(merged.repos.map((repo) => [`github.com/${repoKey(repo)}`, repo])),
    matched: matched.length,
    next: Boolean(deferredQuery && merged.next),
    pending: pages.some((page) => page.isPending),
    error: pages.find((page) => page.error)?.error,
    retry: () => { for (const page of pages) if (page.isError) void page.refetch() },
    needsUpdate: pages.some((page) => routeMissing(page.error)),
  }
}

type GithubTarget = Pick<GithubListedRepo, "owner" | "name" | "accounts"> & Partial<Pick<GithubListedRepo, "default_branch">>

export function useGithubSelection(opts: {
  repo: GithubTarget | null
  machine: Machine | undefined
}) {
  const [branch, setBranch] = useState<string | null>(null)
  const [accountOverride, setAccountOverride] = useState<string | null>(null)

  const machine = opts.machine
  const remote = opts.repo ? "github.com/" + repoKey(opts.repo) : undefined
  const machineId = machine ? machine.id : ""
  const enabled = machine ? machine.online && remote !== undefined : false
  const { data: identity } = useQuery({ ...resolvedQuery(machineId, "", remote), enabled })
  const inherited = identity ? identity.identity : undefined
  const accounts = opts.repo?.accounts ?? []
  const accountId = accounts.find((id) => id === accountOverride) ?? accounts.find((id) => id === inherited) ?? accounts[0]

  const branchesQuery = useQuery({
    queryKey: ["github", "branches", accountId ?? "", opts.repo?.owner ?? "", opts.repo?.name ?? ""],
    queryFn: async () => readGithubBranches(await api<unknown>("/api/github/branches", {
      query: { account: accountId!, owner: opts.repo!.owner, name: opts.repo!.name },
    })),
    enabled: Boolean(accountId && opts.repo),
    staleTime: 60 * 1000,
    retry: false,
  })
  const branchChoices = branchesQuery.data?.branches ?? (opts.repo?.default_branch ? [opts.repo.default_branch] : [])
  const defaultBranch = branchesQuery.data?.default_branch ?? opts.repo?.default_branch
  const chosenBranch = branch && branchChoices.includes(branch) ? branch : defaultBranch ?? null

  const checkoutQuery = useQuery({
    queryKey: ["github", "checkout", machine?.id ?? "", opts.repo?.owner ?? "", opts.repo?.name ?? ""],
    queryFn: async () => readGithubCheckout(await api<unknown>("/api/github/checkout", {
      machine: machine!.id,
      query: { owner: opts.repo!.owner, name: opts.repo!.name },
    })),
    enabled: Boolean(machine?.online && opts.repo),
    staleTime: 30 * 1000,
    retry: false,
  })

  const checkout = checkoutQuery.data
  const start = accountId && opts.repo
    ? { account: accountId, owner: opts.repo.owner, name: opts.repo.name, branch: chosenBranch ?? "" }
    : undefined

  return {
    machine,
    resetBranch: () => setBranch(null),
    accountId,
    setAccountId: (id: string) => { setAccountOverride(id); setBranch(null) },
    branch: chosenBranch,
    setBranch,
    branchChoices,
    defaultBranch,
    checkout,
    error: branchesQuery.error ?? checkoutQuery.error,
    start,
    retry: () => { if (branchesQuery.isError) void branchesQuery.refetch(); if (checkoutQuery.isError) void checkoutQuery.refetch() },
    needsUpdate: routeMissing(branchesQuery.error) || routeMissing(checkoutQuery.error),
  }
}

export function GithubSourceDetail({ repo, accounts, selection }: {
  repo: GithubTarget
  accounts: GithubAccount[]
  selection: ReturnType<typeof useGithubSelection>
}) {
  const accountChoices = accounts.filter((account) => repo.accounts.includes(account.id))
  const account = accountChoices.find((item) => item.id === selection.accountId) ?? accountChoices[0]
  return (
    <div className={cn(meta, "flex min-w-0 flex-wrap items-center gap-x-(--s4)")}>
      <span className="min-w-0 truncate">{`github.com/${repoKey(repo)}`}</span>
      {selection.branch && (
        <Picker label="Branch" className={quiet} value={selection.branch} current={selection.branch} onPick={selection.setBranch}
          items={selection.branchChoices.map((name) => ({ value: name, label: name, detail: name === selection.defaultBranch ? "default" : undefined }))} />
      )}
      {accountChoices.length > 1 && account && (
        <Picker label="Account" className={quiet} value={`@${account.login}`} current={account.id} onPick={selection.setAccountId}
          items={accountChoices.map((item) => ({ value: item.id, label: `@${item.login}` }))} />
      )}
      {selection.needsUpdate ? <p className="basis-full">Update agentpack to load this repository.</p>
        : selection.error ? <p role="alert" className="basis-full wrap-anywhere">{selection.error.message}{traceOf(selection.error) && <> · Trace {traceOf(selection.error)}</>} <button type="button" className={quiet} onClick={selection.retry}>Retry</button></p>
        : account && selection.checkout && selection.machine && <p className="basis-full wrap-anywhere">{githubNote(selection.checkout.reuse, selection.machine.name, account.login)}</p>}
    </div>
  )
}
