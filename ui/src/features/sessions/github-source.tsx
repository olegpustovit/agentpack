import { Fragment, useDeferredValue, useEffect, useState, type KeyboardEvent, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Check } from "lucide-react"
import { Empty, Spinner } from "@/components/kit/feedback"
import { PopupSelect } from "@/components/kit/forms"
import { GroupHeader, SearchField, SegmentedControl, SegmentedControlItem, SourceList, SourceRow } from "@/components/kit/list"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import type { Machine } from "@/features/machines/queries"
import { api, LOCAL, routeMissing } from "@/lib/api"
import { array, boolean, object, optional, string } from "@/lib/validate"
import { cn } from "@/lib/utils"
import { loadSessionSource, saveSessionSource, type SessionSource } from "./choices"

export type GithubAccount = { id: string; login: string; name: string; owners: string[] }
export type GithubRepo = {
  owner: string
  name: string
  private: boolean
  default_branch: string
  clone_url: string
  pushed_at: string
}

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

export function groupReposByOwner(repos: GithubRepo[], owners: string[]) {
  const order = owners.length > 0 ? owners : [...new Set(repos.map((repo) => repo.owner))]
  return order
    .map((owner) => ({ owner, repos: repos.filter((repo) => repo.owner === owner) }))
    .filter((group) => group.repos.length > 0)
}

export function githubStartLabel(reuse?: boolean) {
  return reuse === false ? "Clone and start chat" : "Start chat"
}

export function githubNote(reuse: boolean, machineName: string, login: string) {
  return reuse
    ? `Uses the existing checkout on ${machineName}. Nothing is cloned.`
    : `Clones into the agentpack home on ${machineName} as @${login}. The agent works in its own worktree.`
}

export function pickGithubAccount(accounts: GithubAccount[], remembered?: string) {
  return accounts.find((account) => account.id === remembered) ?? accounts[0]
}

const vaultLink = { to: "/settings/$pane" as const, params: { pane: "connections" as const } }

export function SourceSwitch({
  value,
  onChange,
  disabled,
}: {
  value: SessionSource
  onChange: (source: SessionSource) => void
  disabled?: boolean
}) {
  return (
    <SegmentedControl
      aria-label="Source"
      disabled={disabled}
      value={[value]}
      onValueChange={([next]) => {
        if (next !== "recent" && next !== "github") return
        onChange(next)
        saveSessionSource({ source: next })
      }}
      className="mx-(--s5) w-[calc(100%-2*var(--s5))]"
    >
      <SegmentedControlItem value="recent" className="flex-1">Recent</SegmentedControlItem>
      <SegmentedControlItem value="github" className="flex-1">GitHub</SegmentedControlItem>
    </SegmentedControl>
  )
}

export function useGithubSource({ enabled, machines }: { enabled: boolean; machines: Machine[] }) {
  const saved = loadSessionSource()
  const [query, setQuery] = useState("")
  const deferredQuery = useDeferredValue(query)
  const [accountId, setAccountId] = useState(saved.account ?? "")
  const [selectedKey, setSelectedKey] = useState<string | null>(null)
  const [machineId, setMachineId] = useState(
    () => machines.find((machine) => machine.id === LOCAL && machine.online)?.id
      ?? machines.find((machine) => machine.online)?.id
      ?? LOCAL,
  )
  const [branch, setBranch] = useState<string | null>(null)

  const online = machines.filter((machine) => machine.online)
  const machine = machines.find((item) => item.id === machineId && item.online)
    ?? online.find((item) => item.id === LOCAL)
    ?? online[0]

  const accountsQuery = useQuery({
    queryKey: ["github", "accounts"],
    queryFn: async () => readGithubAccounts(await api<unknown>("/api/github/accounts")),
    enabled,
    staleTime: 60 * 1000,
    retry: false,
  })
  const accounts = accountsQuery.data ?? []
  const account = pickGithubAccount(accounts, accountId)
  useEffect(() => {
    if (enabled && account && account.id !== accountId) setAccountId(account.id)
  }, [account, accountId, enabled])

  const reposQuery = useQuery({
    queryKey: ["github", "repos", account?.id ?? "", deferredQuery.trim()],
    queryFn: async () => readGithubRepos(await api<unknown>("/api/github/repos", {
      query: { account: account!.id, ...(deferredQuery.trim() && { q: deferredQuery.trim() }) },
    })),
    enabled: enabled && Boolean(account),
    staleTime: 60 * 1000,
    retry: false,
  })
  const repos = reposQuery.data?.repos ?? []
  const groups = account ? groupReposByOwner(repos, account.owners) : []
  const flat = groups.flatMap((group) => group.repos)
  const selected = (selectedKey ? flat.find((repo) => repoKey(repo) === selectedKey) : undefined) ?? flat[0] ?? null

  const branchesQuery = useQuery({
    queryKey: ["github", "branches", account?.id ?? "", selected?.owner ?? "", selected?.name ?? ""],
    queryFn: async () => readGithubBranches(await api<unknown>("/api/github/branches", {
      query: { account: account!.id, owner: selected!.owner, name: selected!.name },
    })),
    enabled: enabled && Boolean(account && selected),
    staleTime: 60 * 1000,
    retry: false,
  })
  const branchChoices = branchesQuery.data?.branches ?? (selected ? [selected.default_branch] : [])
  const defaultBranch = branchesQuery.data?.default_branch ?? selected?.default_branch
  const chosenBranch = branch && branchChoices.includes(branch) ? branch : defaultBranch ?? null

  const checkoutQuery = useQuery({
    queryKey: ["github", "checkout", machine?.id ?? "", selected?.owner ?? "", selected?.name ?? ""],
    queryFn: async () => readGithubCheckout(await api<unknown>("/api/github/checkout", {
      machine: machine!.id,
      query: { owner: selected!.owner, name: selected!.name },
    })),
    enabled: enabled && Boolean(machine?.online && selected),
    staleTime: 30 * 1000,
    retry: false,
  })

  const needsUpdate = [accountsQuery.error, reposQuery.error, branchesQuery.error, checkoutQuery.error].some(routeMissing)
  const emptyAccounts = enabled && accountsQuery.isSuccess && accounts.length === 0
  const checkout = checkoutQuery.data
  const start = account && selected && chosenBranch
    ? { account: account.id, owner: selected.owner, name: selected.name, branch: chosenBranch }
    : undefined

  function chooseAccount(id: string) {
    setAccountId(id)
    setSelectedKey(null)
    setBranch(null)
    saveSessionSource({ source: "github", account: id })
  }

  function chooseRepo(repo: GithubRepo) {
    setSelectedKey(repoKey(repo))
    setBranch(null)
  }

  function moveSelection(delta: number) {
    if (!flat.length) return
    const index = Math.max(0, flat.findIndex((repo) => repoKey(repo) === repoKey(selected!)))
    const next = flat[Math.max(0, Math.min(flat.length - 1, index + delta))]
    if (next) chooseRepo(next)
  }

  return {
    query,
    setQuery,
    accounts,
    account,
    chooseAccount,
    groups,
    flat,
    selected,
    chooseRepo,
    moveSelection,
    machine,
    machineId: machine?.id ?? machineId,
    setMachineId: (id: string) => { setMachineId(id); setBranch(null) },
    machines: online,
    branch: chosenBranch,
    setBranch,
    branchChoices,
    defaultBranch,
    checkout,
    checkoutPending: checkoutQuery.isFetching,
    note: account && machine && checkout
      ? githubNote(checkout.reuse, machine.name, account.login)
      : undefined,
    needsUpdate,
    emptyAccounts,
    accountsPending: accountsQuery.isPending,
    accountsError: accountsQuery.error,
    reposPending: reposQuery.isPending,
    reposError: reposQuery.error,
    start,
    startLabel: githubStartLabel(checkout?.reuse),
    ready: Boolean(start && checkout && machine?.online),
  }
}

export type GithubSourceState = ReturnType<typeof useGithubSource>

export function GithubSourceList({ state, lead, disabled }: { state: GithubSourceState; lead?: ReactNode; disabled?: boolean }) {
  function onSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault()
      state.moveSelection(event.key === "ArrowDown" ? 1 : -1)
    }
  }

  return (
    <aside className="flex min-h-0 flex-col gap-(--s3) border-r-[0.5px] border-(--sep) bg-(--sidebar) pt-(--s5) max-[760px]:border-r-0">
      {lead}
      <div className="flex min-w-0 items-center gap-(--s2) px-(--s5)">
        <SearchField
          type="search"
          aria-label="Search repositories"
          placeholder="Search repositories"
          autoComplete="off"
          spellCheck={false}
          disabled={disabled || state.emptyAccounts || state.needsUpdate}
          value={state.query}
          onChange={(event) => state.setQuery(event.target.value)}
          onKeyDown={onSearchKeyDown}
        />
      </div>
      {state.needsUpdate ? (
        <Empty title="Needs update">Update Agentpack on this gateway to start chats from GitHub.</Empty>
      ) : state.accountsPending ? (
        <p role="status" className="px-(--s5) text-(--fg2)">Loading GitHub accounts…</p>
      ) : state.emptyAccounts ? (
        <Empty title="No GitHub accounts">
          Add a Git identity with a GitHub sign-in in{" "}
          <Link {...vaultLink} className="text-(--accent) hover:underline">Settings › Vault</Link>
          {" "}to browse repositories here.
        </Empty>
      ) : state.accountsError ? (
        <p role="alert" className="px-(--s5) text-(--fg2)">{state.accountsError.message}</p>
      ) : (
        <SourceList aria-label="Repositories" className="flex-1 px-(--s4)">
          {state.account && (
            <Menu>
              <MenuTrigger
                render={
                  <Button
                    type="button"
                    variant="ghost"
                    disabled={disabled}
                    aria-label={`GitHub account @${state.account.login}`}
                    className="mb-(--s2) h-auto w-full justify-start gap-(--s3) px-(--s3) py-(--s3)"
                  />
                }
              >
                <span aria-hidden className="flex size-7 shrink-0 items-center justify-center rounded-full bg-(--track) text-(length:--fs-sm) font-semibold">
                  {state.account.login.slice(0, 1).toUpperCase()}
                </span>
                <span className="min-w-0 flex-1 text-left">
                  <span className="block truncate font-medium">@{state.account.login}</span>
                  <span className="block truncate text-(length:--fs-xs) text-(--fg2)">
                    {`${state.account.name.trim() || "Personal"} · ${state.account.owners.length} owners`}
                  </span>
                </span>
                <span aria-hidden className="text-(--fg2)">⌄</span>
              </MenuTrigger>
              <MenuContent align="start" className="min-w-56">
                {state.accounts.map((item) => (
                  <MenuItem
                    key={item.id}
                    icon={<Check aria-hidden className={cn("size-3.5", item.id !== state.account?.id && "invisible")} />}
                    onClick={() => state.chooseAccount(item.id)}
                  >
                    <span className="flex min-w-0 flex-col">
                      <span>@{item.login}</span>
                      <span className="text-(length:--fs-xs) text-(--fg2)">{item.owners.join(", ")}</span>
                    </span>
                  </MenuItem>
                ))}
                <DropdownMenuSeparator />
                <MenuItem render={<Link {...vaultLink} />}>Add GitHub account…</MenuItem>
                <MenuItem render={<Link {...vaultLink} />}>Manage in Settings › Vault</MenuItem>
              </MenuContent>
            </Menu>
          )}
          {state.reposPending && state.flat.length === 0 ? (
            <p role="status" className="px-(--s3) text-(--fg2)">Loading repositories…</p>
          ) : state.reposError ? (
            <p role="alert" className="px-(--s3) text-(--fg2)">{state.reposError.message}</p>
          ) : state.flat.length === 0 ? (
            <p className="px-(--s3) text-(--fg2)">
              {state.query.trim()
                ? `No repositories match “${state.query.trim()}” for @${state.account?.login}.`
                : `No repositories for @${state.account?.login}.`}
            </p>
          ) : state.groups.map((group) => (
            <Fragment key={group.owner}>
              <GroupHeader>{group.owner}</GroupHeader>
              {group.repos.map((repo) => (
                <SourceRow
                  key={repoKey(repo)}
                  type="button"
                  selected={state.selected === repo}
                  title={`github.com/${repoKey(repo)}`}
                  disabled={disabled}
                  onClick={() => state.chooseRepo(repo)}
                  className="h-auto flex-col items-stretch gap-0 px-(--s5) py-(--s3)"
                >
                  <span className="flex min-w-0 items-baseline gap-(--s3)">
                    <span className="min-w-0 flex-1 truncate font-semibold">{repo.name}</span>
                    {repo.private && <span className="shrink-0 text-(length:--fs-xs) opacity-70">Private</span>}
                  </span>
                  <span className="truncate text-(length:--fs-xs) opacity-70">{repo.owner}</span>
                </SourceRow>
              ))}
            </Fragment>
          ))}
        </SourceList>
      )}
    </aside>
  )
}

export function GithubSourceDetail({ state, disabled }: { state: GithubSourceState; disabled?: boolean }) {
  if (state.needsUpdate || state.emptyAccounts) return null
  const repo = state.selected
  if (!repo || !state.machine) {
    return <p className="text-(--fg2)">{state.accountsPending || state.reposPending ? "Loading…" : "Choose a repository."}</p>
  }
  return (
    <div className="flex min-h-0 min-w-0 flex-col gap-(--s6)">
      <header className="flex min-w-0 items-start gap-(--s4)">
        <div className="flex min-w-0 flex-1 flex-col gap-(--s1)">
          <h2 className="truncate text-(length:--fs-lg) font-semibold">{repo.name}</h2>
          <p className="truncate text-(length:--fs-sm) text-(--fg2)">{`github.com/${repoKey(repo)}`}</p>
        </div>
        <PopupSelect
          label="Machine"
          value={state.machineId}
          disabled={disabled || state.machines.length === 0}
          onValueChange={state.setMachineId}
          items={state.machines.map((machine) => ({
            value: machine.id,
            label: machine.name,
            detail: state.checkout?.reuse && machine.id === state.machineId ? "Already cloned" : "Will clone",
          }))}
        />
      </header>
      <dl className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-(--s4) gap-y-(--s3) text-(length:--fs-sm)">
        <dt className="text-(--fg2)">Branch</dt>
        <dd>
          <PopupSelect
            label="Branch"
            value={state.branch ?? ""}
            disabled={disabled || !state.branchChoices.length}
            onValueChange={state.setBranch}
            items={state.branchChoices.map((name) => ({
              value: name,
              label: name,
              detail: name === state.defaultBranch ? "Default branch" : undefined,
            }))}
          />
        </dd>
        <dt className="text-(--fg2)">Folder</dt>
        <dd className="min-w-0">
          {state.checkoutPending && !state.checkout ? (
            <span role="status" className="inline-flex items-center gap-(--s2) text-(--fg2)"><Spinner /> Resolving folder…</span>
          ) : (
            <span className="block truncate font-(family-name:--mono) text-(length:--fs-xs)" title={state.checkout?.path}>
              {state.checkout?.path ?? "—"}
            </span>
          )}
        </dd>
      </dl>
      {state.note && <p className="text-(length:--fs-sm) text-(--fg2)">{state.note}</p>}
    </div>
  )
}
