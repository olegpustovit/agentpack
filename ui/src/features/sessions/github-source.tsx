import { useDeferredValue, useState } from "react"
import { useQueries, useQuery } from "@tanstack/react-query"
import { Spinner } from "@/components/kit/feedback"
import { PopupSelect } from "@/components/kit/forms"
import type { Machine } from "@/features/machines/queries"
import { api, LOCAL, routeMissing } from "@/lib/api"
import { array, boolean, object, optional, string } from "@/lib/validate"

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
  return `${repo.owner}/${repo.name}`
}

// Mirrors gateway normalizeOrigin for https/ssh remotes used to dedupe Found vs On GitHub.
export function normalizeGithubOrigin(raw: string) {
  const value = raw.trim()
  if (!value) return ""
  try {
    const url = new URL(value.replace(/^git@([^:]+):/, "https://$1/"))
    if (!url.hostname) return ""
    return `${url.hostname.toLowerCase()}/${url.pathname.replace(/\.git$/i, "").replace(/^\/+|\/+$/g, "").toLowerCase()}`
  } catch {
    return ""
  }
}

export function githubStartLabel(reuse?: boolean) {
  return reuse === false ? "Clone and start chat" : "Start chat"
}

export function githubNote(reuse: boolean, machineName: string, login: string) {
  return reuse
    ? `Uses the existing checkout on ${machineName}. Nothing is cloned; if it is on another branch, the agent gets its own worktree.`
    : `Clones into the agentpack home on ${machineName} as @${login}. The agent works in its own worktree.`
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
  const visible = repos.filter((repo) => !opts.excludeOrigins.has(normalizeGithubOrigin(repo.clone_url)))
  if (!opts.query.trim()) return visible.slice(0, opts.emptyLimit ?? 5)
  return visible
}

export function useGithubAccounts(enabled: boolean) {
  const query = useQuery({
    queryKey: ["github", "accounts"],
    queryFn: async () => readGithubAccounts(await api<unknown>("/api/github/accounts")),
    enabled,
    staleTime: 60 * 1000,
    retry: false,
  })
  return {
    accounts: query.data ?? [],
    pending: query.isPending,
    error: query.error,
    needsUpdate: routeMissing(query.error),
    empty: query.isSuccess && (query.data?.length ?? 0) === 0,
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
    matched: matched.length,
    next: Boolean(deferredQuery && merged.next),
    pending: pages.some((page) => page.isPending),
    error: pages.find((page) => page.error)?.error,
    needsUpdate: pages.some((page) => routeMissing(page.error)),
  }
}

/** Machine names that already have this origin, for the On GitHub row subtitle. */
export function githubCloneMachines(
  repo: GithubListedRepo,
  places: { machineName: string; row: { git?: { origin?: string } } }[],
) {
  const origin = normalizeGithubOrigin(repo.clone_url)
  if (!origin) return []
  return [...new Set(
    places
      .filter((place) => normalizeGithubOrigin(place.row.git?.origin ?? "") === origin)
      .map((place) => place.machineName),
  )]
}

export function useGithubSelection(opts: {
  enabled: boolean
  repo: GithubListedRepo | null
  accountId: string | null
  machines: Machine[]
}) {
  const [machineId, setMachineId] = useState(
    () => opts.machines.find((machine) => machine.id === LOCAL && machine.online)?.id
      ?? opts.machines.find((machine) => machine.online)?.id
      ?? LOCAL,
  )
  const [branch, setBranch] = useState<string | null>(null)
  const [accountOverride, setAccountOverride] = useState<string | null>(null)

  const online = opts.machines.filter((machine) => machine.online)
  const machine = opts.machines.find((item) => item.id === machineId && item.online)
    ?? online.find((item) => item.id === LOCAL)
    ?? online[0]
  const accountId = (accountOverride && opts.repo?.accounts.includes(accountOverride) ? accountOverride : null)
    ?? opts.accountId
    ?? opts.repo?.accounts[0]
    ?? null

  const branchesQuery = useQuery({
    queryKey: ["github", "branches", accountId ?? "", opts.repo?.owner ?? "", opts.repo?.name ?? ""],
    queryFn: async () => readGithubBranches(await api<unknown>("/api/github/branches", {
      query: { account: accountId!, owner: opts.repo!.owner, name: opts.repo!.name },
    })),
    enabled: opts.enabled && Boolean(accountId && opts.repo),
    staleTime: 60 * 1000,
    retry: false,
  })
  const branchChoices = branchesQuery.data?.branches ?? (opts.repo ? [opts.repo.default_branch] : [])
  const defaultBranch = branchesQuery.data?.default_branch ?? opts.repo?.default_branch
  const chosenBranch = branch && branchChoices.includes(branch) ? branch : defaultBranch ?? null

  const checkoutQuery = useQuery({
    queryKey: ["github", "checkout", machine?.id ?? "", opts.repo?.owner ?? "", opts.repo?.name ?? ""],
    queryFn: async () => readGithubCheckout(await api<unknown>("/api/github/checkout", {
      machine: machine!.id,
      query: { owner: opts.repo!.owner, name: opts.repo!.name },
    })),
    enabled: opts.enabled && Boolean(machine?.online && opts.repo),
    staleTime: 30 * 1000,
    retry: false,
  })

  const checkout = checkoutQuery.data
  const start = accountId && opts.repo && chosenBranch
    ? { account: accountId, owner: opts.repo.owner, name: opts.repo.name, branch: chosenBranch }
    : undefined

  return {
    machine,
    machineId: machine?.id ?? machineId,
    setMachineId: (id: string) => { setMachineId(id); setBranch(null) },
    machines: online,
    accountId,
    setAccountId: (id: string) => { setAccountOverride(id); setBranch(null) },
    branch: chosenBranch,
    setBranch,
    branchChoices,
    defaultBranch,
    checkout,
    checkoutPending: checkoutQuery.isFetching,
    start,
    startLabel: githubStartLabel(checkout?.reuse),
    ready: Boolean(start && checkout && machine?.online),
    needsUpdate: routeMissing(branchesQuery.error) || routeMissing(checkoutQuery.error),
  }
}

export function GithubSourceDetail({
  repo,
  accounts,
  selection,
  disabled,
}: {
  repo: GithubListedRepo
  accounts: GithubAccount[]
  selection: ReturnType<typeof useGithubSelection>
  disabled?: boolean
}) {
  const accountChoices = accounts.filter((account) => repo.accounts.includes(account.id))
  const account = accountChoices.find((item) => item.id === selection.accountId) ?? accountChoices[0]
  if (!selection.machine) return <p className="text-(--fg2)">Choose a repository.</p>
  return (
    <div className="flex min-h-0 min-w-0 flex-col gap-(--s6)">
      <header className="flex min-w-0 flex-wrap items-start gap-(--s4)">
        <div className="flex min-w-0 flex-1 flex-col gap-(--s1)">
          <h2 className="truncate text-(length:--fs-lg) font-semibold">{repo.name}</h2>
          <p className="truncate text-(length:--fs-sm) text-(--fg2)">{`github.com/${repoKey(repo)}`}</p>
        </div>
        {accountChoices.length > 1 && (
          <PopupSelect
            label="Account"
            value={selection.accountId ?? ""}
            disabled={disabled}
            onValueChange={selection.setAccountId}
            items={accountChoices.map((item) => ({ value: item.id, label: `@${item.login}` }))}
          />
        )}
        <PopupSelect
          label="Machine"
          value={selection.machineId}
          disabled={disabled || selection.machines.length === 0}
          onValueChange={selection.setMachineId}
          items={selection.machines.map((machine) => ({
            value: machine.id,
            label: machine.name,
            detail: selection.checkout?.reuse && machine.id === selection.machineId ? "Already cloned" : "Will clone",
          }))}
        />
      </header>
      <dl className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-(--s4) gap-y-(--s3) text-(length:--fs-sm)">
        <dt className="text-(--fg2)">Branch</dt>
        <dd>
          <PopupSelect
            label="Branch"
            value={selection.branch ?? ""}
            disabled={disabled || !selection.branchChoices.length}
            onValueChange={selection.setBranch}
            items={selection.branchChoices.map((name) => ({
              value: name,
              label: name,
              detail: name === selection.defaultBranch ? "Default branch" : undefined,
            }))}
          />
        </dd>
        <dt className="text-(--fg2)">Folder</dt>
        <dd className="min-w-0">
          {selection.checkoutPending && !selection.checkout ? (
            <span role="status" className="inline-flex items-center gap-(--s2) text-(--fg2)"><Spinner /> Resolving folder…</span>
          ) : (
            <span className="block truncate font-(family-name:--mono) text-(length:--fs-xs)" title={selection.checkout?.path}>
              {selection.checkout?.path ?? "—"}
            </span>
          )}
        </dd>
      </dl>
      {account && selection.checkout && (
        <p className="text-(length:--fs-sm) text-(--fg2)">
          {githubNote(selection.checkout.reuse, selection.machine.name, account.login)}
        </p>
      )}
    </div>
  )
}
