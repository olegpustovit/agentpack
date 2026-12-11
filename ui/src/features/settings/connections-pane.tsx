import { useEffect, useState, type FormEvent, type ReactNode } from "react"
import { useMutationState, useQuery, useQueryClient } from "@tanstack/react-query"
import { getRouteApi } from "@tanstack/react-router"
import { LoadError, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { Field, FieldError, FieldGrid, FieldLabel } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useEventsConnected } from "@/features/events/use-events"
import { api, ApiError, errorText, traceOf } from "@/lib/api"
import { useIntent } from "@/lib/intent"
import { patchQuery } from "@/lib/query-client"
import { hud } from "@/lib/hud"
import { useMachineQueries, useMachines } from "@/features/machines/queries"
import { projectsQuery } from "@/features/sessions/queries"
import { catalogQuery, useSettled } from "@/features/sessions/package-queries"
import { connectionsQuery, installedServers, loginsFor, serverName, signIn, signInOutcome, startSignIn, type Connection, type InstalledServer } from "./connections-model"
import { SignInSheet, VaultAgents } from "./vault-agents"
import { Group, Word, Row, RowWord, Slot } from "@/features/system/row"
import { harnessName } from "@/lib/format"
import { GitIdentities, type GitSheet } from "@/features/git-identities/vault"
import { identitiesQuery } from "@/features/git-identities/model"
import { AGENTS_MODULE, secretReach, sharedSignInsQuery, vaultAgents } from "./vault-model"
import { SecretSheet, savingSecret, type SecretDraft } from "./vault-secrets"
import { label } from "@/features/sessions/galley"

const route = getRouteApi("/_app/system")
const returningConnectionKey = "agentpack.mcp.returning-connection"
const clearedCallback = { callback: undefined, oauth_login: undefined, connection: undefined }
const addingConnection = { id: "add-vault-connection" }

function returningConnection() {
  try {
    return sessionStorage.getItem(returningConnectionKey) || undefined
  } catch {
    return undefined
  }
}

function forgetReturningConnection() {
  try { sessionStorage.removeItem(returningConnectionKey) } catch { /* Storage is optional. */ }
}

async function openConnectionsLogin(input: Parameters<typeof startSignIn>[0], connection?: string) {
  const search = connection ? `?${new URLSearchParams({ connection })}` : ""
  const login = await startSignIn({ ...input, return_to: `/settings/connections${search}` })
  try {
    sessionStorage.setItem(returningConnectionKey, connection ?? "")
  } catch {
    // The return path still identifies the affected row while the login is valid.
  }
  location.assign(login.authorize_url)
}

type LoginFeedback = { message: string; trace?: string }
const callbackMessages = {
  denied: "The server declined sign-in.",
  expired: "This sign-in link expired or was already used.",
  canceled: "Sign-in canceled.",
}

// ledger.css shows the head only when two or more parts hold something.
function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="vault-part not-first:pt-(--s5)">
      <h3 className={label}>{title}</h3>
      {children}
    </div>
  )
}

// Everything stored for agents, by name, with one Add.
export function Vault() {
  const [adding, setAdding] = useState<string>()
  const [signingIn, setSigningIn] = useState<string>()
  const [gitSheet, setGitSheet] = useState<GitSheet>()
  const [addingSecret, setAddingSecret] = useState(false)
  const shared = useQuery(sharedSignInsQuery).data ?? []
  const noIdentities = useQuery(identitiesQuery).data?.identities.length === 0
  const signable = vaultAgents.filter((harness) => !shared.some((row) => row.harness === harness && (row.state === "shared" || row.state === "expired")))
  const [returning] = useState(returningConnection)
  const { callback, oauth_login: login, connection } = route.useSearch()
  const reported = callback === "denied" || callback === "expired" || callback === "canceled" ? callback : undefined
  const navigate = route.useNavigate()
  const queryClient = useQueryClient()
  const connections = useQuery(connectionsQuery(useEventsConnected()))
  const machines = useMachines()
  const projects = useMachineQueries(projectsQuery)
  const installed = installedServers(machines.flatMap((machine) => projects.byMachine[machine.id]?.data ?? []))
  const [loginSince] = useState(Date.now)
  const outcome = useQuery({
    queryKey: ["mcp-credential-login", login],
    queryFn: ({ signal }) => {
      if (Date.now() - loginSince >= 60_000) throw new Error("Sign-in didn’t complete within a minute.")
      return signInOutcome(login ?? "", AbortSignal.any([signal, AbortSignal.timeout(10_000)]))
    },
    enabled: Boolean(login) && !reported,
    retry: false,
    staleTime: Infinity,
    refetchInterval: (query) => query.state.data?.status === "pending" && !query.state.error ? 1_000 : false,
  })
  const connected = outcome.data?.status === "connected" && !reported
  useEffect(() => {
    if (connected) void queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
  }, [connected, queryClient])
  const pendingCredentials = useMutationState({
    filters: { status: "pending", predicate: (mutation) => mutation.options.scope?.id === savingSecret.id || mutation.options.scope?.id === addingConnection.id },
    select: (mutation) => {
      const { id, input } = mutation.state.variables as { id: string; input: SecretDraft | ConnectionDraft }
      if ("values" in input) return { id, label: input.label, match: "", names: Object.keys(input.values) }
      if (input.method === "oauth") return undefined
      const label = input.label.trim() || URL.parse(input.url)?.hostname || input.url.trim()
      return { id, label, match: input.method === "header" ? input.url.trim().replace(/\/+$/, "") : "", names: input.method === "env" ? [input.variable] : [] }
    },
  }).filter((item) => item !== undefined)
  const add = (
    <Menu>
      <MenuTrigger render={<Word>Add</Word>} />
      <MenuContent align="start" className="w-max">
        <MenuItem onClick={() => setAdding("")}>Connection…</MenuItem>
        <MenuItem onClick={() => setAddingSecret(true)}>Secret…</MenuItem>
        <MenuItem onClick={() => setGitSheet("add")}>Git identity…</MenuItem>
        <MenuItem onClick={() => setGitSheet("import")}>Git identities from machines…</MenuItem>
        {signable.length > 0 && <DropdownMenuSeparator />}
        {signable.map((harness) => <MenuItem key={harness} onClick={() => setSigningIn(harness)}>{`Sign in to ${harnessName(harness)}…`}</MenuItem>)}
      </MenuContent>
    </Menu>
  )
  const frame = (children: ReactNode, secrets: string[] = []) => (
    <Group title="Vault" action={add}>
      <Part title="Agent sign-ins"><VaultAgents onSignIn={setSigningIn} /></Part>
      <Part title="Git identities"><GitIdentities sheet={gitSheet} setSheet={setGitSheet} /></Part>
      <Part title="Connections and secrets">{children}</Part>
      <Sheet open={signingIn !== undefined} onOpenChange={(open) => !open && setSigningIn(undefined)}>
        {signingIn && <SignInSheet key={signingIn} harness={signingIn} />}
      </Sheet>
      <Sheet open={addingSecret} onOpenChange={setAddingSecret}>
        {addingSecret && <SecretSheet taken={secrets} onDone={() => setAddingSecret(false)} />}
      </Sheet>
    </Group>
  )
  if (connections.error) return frame(<LoadError what="MCP connections" error={connections.error} retry={() => void connections.refetch()} />)
  if (!connections.data) return frame(<RowSkeleton lines={2} />)
  const remote = connections.data.credentials.filter((connection) => connection.match)
  const servers = [...new Set(remote.map((connection) => connection.match))]
  const local = connections.data.credentials.filter((connection) => !connection.match)
  const unsigned = installed.filter((server) => !servers.includes(server.url))
  const targetID = outcome.data?.credential_id ?? connection ?? (reported === "expired" ? returning : undefined)
  const target = remote.find((credential) => credential.id === targetID && credential.kind === "oauth")
  const reason = reported ?? (outcome.error instanceof ApiError && outcome.error.status === 404 ? "expired" : undefined)
  const feedback: LoginFeedback | undefined =
    reason ? { message: callbackMessages[reason], trace: traceOf(outcome.error) }
      : outcome.data?.status === "failed" || outcome.error ? { message: outcome.data?.error || (outcome.error && errorText(outcome.error)) || "Sign-in didn't complete.", trace: traceOf(outcome.error) } : undefined
  const awaitingLogin = Boolean(login && !connected && !feedback)
  function dismissFeedback() {
    forgetReturningConnection()
    void navigate({ replace: true, search: (previous) => ({ ...previous, ...clearedCallback }) })
  }
  const oauth = connections.data.credentials.some((connection) => connection.kind === "oauth")
  return frame(
    <>
      {awaitingLogin && <Working label="Checking sign-in" since={loginSince} />}
      {feedback && !target && <p className="flex flex-wrap items-center gap-(--s4) text-(length:--t-body)" role="alert">
        {feedback.message}{feedback.trace && <code>{feedback.trace}</code>}
        <Word onClick={() => { dismissFeedback(); setAdding("") }}>Try again</Word>
        <Word onClick={dismissFeedback}>Done</Word>
      </p>}
      {!unsigned.length && !connections.data.credentials.length && !pendingCredentials.length && noIdentities && !shared.some((row) => row.state === "shared") && <Row label="Nothing stored" />}
      {unsigned.length + connections.data.credentials.length + pendingCredentials.length > 0 && <ul>
        {pendingCredentials.filter((draft) => !connections.data.credentials.some((item) => item.label === draft.label && item.match === draft.match)).map((draft) => (
          <li key={draft.id}><Row label={<Pending pending>{draft.label}</Pending>} note={draft.match ? serverName(draft.match) : draft.names.join(", ")} /></li>
        ))}
        {unsigned.map((server) => <InstalledRow key={server.url} server={server} />)}
        {servers.flatMap((match) => loginsFor(match, remote).map((connection, index, logins) => (
          <ConnectionRow key={connection.id} connection={connection} single={logins.length === 1} first={index === 0}
            feedback={target?.id === connection.id ? feedback : undefined} dismissFeedback={dismissFeedback} />
        )))}
        {local.map((connection) => <ConnectionRow key={connection.id} connection={connection} single pending={pendingCredentials.some((draft) => draft.label === connection.label && !draft.match)} />)}
      </ul>}
      {oauth && <RevokeAll />}
      <Sheet open={adding !== undefined} onOpenChange={(open) => !open && setAdding(undefined)}>
        {adding !== undefined && <AddConnection key={adding} initialURL={adding} remote={remote} installed={installed} callbackURL={connections.data.callbackURL} onDone={() => setAdding(undefined)} />}
      </Sheet>
    </>,
    local.map((secret) => secret.label),
  )
}

function ConnectionRow({ connection, single, first = false, pending = false, feedback, dismissFeedback }: { connection: Connection; single: boolean; first?: boolean; pending?: boolean; feedback?: LoginFeedback; dismissFeedback?: () => void }) {
  const queryClient = useQueryClient()
  const [removing, setRemoving] = useState(false)
  const [revoking, setRevoking] = useState("")
  const [replacing, setReplacing] = useState(false)
  const [granting, setGranting] = useState(false)
  const secret = connection.kind === "env"
  const key = connectionsQuery(false).queryKey
  const refresh = () => queryClient.invalidateQueries({ queryKey: key })
  const remove = useIntent({
    request: () => api(`/api/mcp/credentials/${encodeURIComponent(connection.id)}`, { method: "DELETE" }),
    apply: () => {
      void queryClient.cancelQueries({ queryKey: key })
      const previous = queryClient.getQueryData(key)
      queryClient.setQueryData(key, (old) => old && { ...old, credentials: old.credentials.filter((item) => item.id !== connection.id) })
      return () => queryClient.setQueryData(key, (old) => {
        if (!old || old.credentials.some((item) => item.id === connection.id)) return old
        const index = previous?.credentials.findIndex((item) => item.id === connection.id) ?? -1
        return { ...old, credentials: old.credentials.toSpliced(index < 0 ? old.credentials.length : index, 0, connection) }
      })
    },
    accepted: () => {
      hud.success(`Removed ${connection.label} on every machine.`)
      void refresh()
    },
    failed: (error, _, retry) => hud.error(`Couldn't remove ${connection.label}: ${errorText(error)}`, retry, error),
  })
  const revoke = useIntent({
    request: (module: string) => api(`/api/mcp/credentials/${encodeURIComponent(connection.id)}/approvals`, { method: "DELETE", body: { module } }),
    apply: (module) => {
      void queryClient.cancelQueries({ queryKey: key })
      queryClient.setQueryData(key, (old) => old && { ...old, credentials: old.credentials.map((item) => item.id === connection.id ? { ...item, plugins: item.plugins.filter((value) => value !== module) } : item) })
      return () => queryClient.setQueryData(key, (old) => old && { ...old, credentials: old.credentials.map((item) => item.id === connection.id && !item.plugins.includes(module) ? { ...item, plugins: [...item.plugins, module] } : item) })
    },
    accepted: refresh,
    failed: (error, module, retry) => hud.error(`Couldn't revoke ${module}: ${errorText(error)}`, retry, error),
  })
  // Gives an existing secret to agents without asking for its values again.
  const grant = useIntent({
    request: () => api(`/api/mcp/credentials/${encodeURIComponent(connection.id)}/approvals`, { method: "POST", body: { module: AGENTS_MODULE } }),
    accepted: refresh,
    failed: (error, _, retry) => hud.error(`Couldn't give ${connection.label} to agents: ${errorText(error)}`, retry, error),
  })
  const reconnect = useIntent({
    request: () => openConnectionsLogin({ url: connection.match, label: connection.label }, connection.id),
    failed: (error, _, retry) => hud.error(`Couldn't reconnect ${connection.label}: ${errorText(error)}`, retry, error),
  })
  const problem = connection.status === "needs_login"
  const kind = { oauth: "Signed in", header: "Token header" }[connection.kind] ?? connection.kind
  const plugins = connection.plugins.filter((module) => module !== AGENTS_MODULE).map((module) => module.split("/").pop() ?? module)
  const moduleName = (module: string) => (module === AGENTS_MODULE ? "agent access" : module.split("/").pop())
  return (
    <li ref={feedback ? (element) => element?.scrollIntoView({ block: "nearest" }) : undefined} className="set-item flex min-h-(--row-h-2) min-w-0 flex-wrap items-center gap-x-(--s4)">
      <div className="set-label min-w-0 flex-1">
        <p className="text-(length:--t-body) wrap-anywhere"><Pending pending={pending || revoke.isPending || grant.isPending || reconnect.isPending}>{connection.label}</Pending></p>
        <p className="text-(length:--t-meta) text-(--text2) wrap-anywhere" title={connection.plugins.join(", ")}>
          {[
            connection.match && serverName(connection.match),
            secret ? connection.names.join(", ") : problem ? "needs sign-in" : kind.toLowerCase(),
            secret && secretReach(connection.plugins),
            first && !single && "default",
            plugins.length > 0 && `used by ${plugins.join(", ")}`,
          ].filter(Boolean).join(" · ")}
        </p>
        {feedback && <div className="flex flex-wrap items-center gap-(--s4)">
          <span role="alert">{feedback.message}{feedback.trace && <> · <code>{feedback.trace}</code></>}</span>
          <Word onClick={() => { if (!reconnect.isPending) reconnect.mutate(undefined) }}>Try again</Word>
          <Word onClick={dismissFeedback}>Done</Word>
        </div>}
      </div>
      <Slot>
        {problem && connection.kind === "oauth" && !feedback && (
          <Word onClick={() => { if (!reconnect.isPending) reconnect.mutate(undefined) }}>Reconnect</Word>
        )}
        {!problem && connection.kind === "oauth" && <RowWord onClick={() => { if (!reconnect.isPending) reconnect.mutate(undefined) }}>Reconnect</RowWord>}
        {secret && <RowWord onClick={() => setReplacing(true)}>Replace values</RowWord>}
      </Slot>
      <Menu>
        <MenuTrigger render={<RowMoreButton aria-label={`${connection.label} actions`} className="opacity-100 data-popup-open:opacity-100" />} />
        <MenuContent align="end" className="w-max">
          {connection.kind === "oauth" && <MenuItem onClick={() => { if (!reconnect.isPending) reconnect.mutate(undefined) }}>Reconnect…</MenuItem>}
          {secret && <MenuItem onClick={() => setReplacing(true)}>Replace values…</MenuItem>}
          {secret && !connection.plugins.includes(AGENTS_MODULE) && <MenuItem onClick={() => setGranting(true)}>Give to agents…</MenuItem>}
          {connection.plugins.length > 0 && <DropdownMenuSeparator className="mx-[11px] my-[5px]" />}
          {connection.plugins.map((module) => (
            <MenuItem key={module} onClick={() => setRevoking(module)}>{`Revoke ${moduleName(module)}…`}</MenuItem>
          ))}
          <DropdownMenuSeparator className="mx-[11px] my-[5px]" />
          <MenuItem danger onClick={() => setRemoving(true)}>Remove…</MenuItem>
        </MenuContent>
      </Menu>
      <ConfirmAlert open={Boolean(revoking)} onOpenChange={(open) => !open && setRevoking("")}>
        {revoking && <ConfirmAlertContent
          title={`Revoke ${moduleName(revoking)}?`}
          description={revoking === AGENTS_MODULE
            ? `Agents on every machine stop receiving ${connection.label} at their next start. Values they already printed are not erased.`
            : `Remove its approval to use ${connection.label} on every machine. You can approve it again the next time a project requests this login.`}
          destructiveLabel="Revoke approval"
          onConfirm={() => { revoke.mutate(revoking); setRevoking("") }}
        />}
      </ConfirmAlert>
      <ConfirmAlert open={granting} onOpenChange={setGranting}>
        {granting && <ConfirmAlertContent
          title={`Give ${connection.label} to agents?`}
          description={`Agent chats you start on any machine get ${connection.names.join(", ")} in their environment. Running chats get it after a restart. Terminals never get it.`}
          destructiveLabel="Give to agents"
          destructive={false}
          onConfirm={() => { setGranting(false); grant.mutate(undefined) }}
        />}
      </ConfirmAlert>
      <Sheet open={replacing} onOpenChange={setReplacing}>
        {replacing && <SecretSheet secret={connection} onDone={() => setReplacing(false)} />}
      </Sheet>
      <ConfirmAlert open={removing} onOpenChange={setRemoving}>
        {removing && <ConfirmAlertContent
          title={connection.match ? `Remove the ${serverName(connection.match)} login “${connection.label}”?` : `Remove “${connection.label}”?`}
          description={secret
            ? "Every machine stops receiving these variables at the next start. Copies already printed or replicated are not erased: rotate the values at their providers."
            : first && !single
            ? "CLIs on every machine lose this login at their next launch, and the next login becomes the default. A signed-in token is also revoked where the server supports it."
            : "CLIs on every machine lose this login at their next launch. A signed-in token is also revoked where the server supports it."}
          destructiveLabel="Remove"
          onConfirm={() => { setRemoving(false); remove.mutate(undefined) }}
        />}
      </ConfirmAlert>
    </li>
  )
}

// A remote server a project installed that has no login yet: agents cannot sign in from a chat, so Vault offers it.
function InstalledRow({ server }: { server: InstalledServer }) {
  const signIn = useIntent({
    request: () => openConnectionsLogin({ url: server.url, label: server.name, modules: server.modules }),
    failed: (error, _, retry) => hud.error(`Couldn't sign in to ${server.name}: ${errorText(error)}`, retry, error),
  })
  return (
    <li className="set-item flex min-h-(--row-h-2) min-w-0 items-center gap-(--s4)">
      <div className="set-label min-w-0 flex-1">
        <p className="truncate text-(length:--t-body)">{server.name}</p>
        <p className="truncate text-(length:--t-meta) text-(--text2)">{`not signed in · ${new URL(server.url).host}`}</p>
      </div>
      <Slot><Pending pending={signIn.isPending}><Word aria-label={`Sign in to ${server.name}`} onClick={() => { if (!signIn.isPending) signIn.mutate(undefined) }}>Sign in</Word></Pending></Slot>
    </li>
  )
}

// After a machine leaves the mesh it keeps the tokens it received; revoking them makes every login sign in again.
function RevokeAll() {
  const queryClient = useQueryClient()
  const [confirming, setConfirming] = useState(false)
  const revoke = useIntent({
    request: () => api<{ revoked: number }>("/api/mcp/credentials/revoke-all", { method: "POST" }),
    apply: () => patchQuery(queryClient, connectionsQuery(false).queryKey, (old) => ({
      ...old, credentials: old.credentials.map((item) => item.kind === "oauth" ? { ...item, status: "needs_login" } : item),
    })),
    accepted: ({ revoked }) => {
      hud.success(`Signed out of ${revoked} login${revoked === 1 ? "" : "s"}. Reconnect each one to use it again.`)
      void queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
    },
    failed: (error, _, retry) => hud.error(`Couldn't sign out of the logins: ${errorText(error)}`, retry, error),
  })
  return (
    <>
      <Menu>
        <MenuTrigger render={<Word><Pending pending={revoke.isPending}>MCP logins…</Pending></Word>} />
        <MenuContent align="end" className="w-max">
          <MenuItem danger onClick={() => setConfirming(true)}>Sign out of all OAuth logins…</MenuItem>
        </MenuContent>
      </Menu>
      <ConfirmAlert open={confirming} onOpenChange={setConfirming}>
        {confirming && <ConfirmAlertContent
          title="Sign out of all MCP logins?"
          description="Sign out of this account’s OAuth logins on every machine and revoke their tokens where the provider supports it. Use this after removing a machine, which keeps the logins it received. Rotate token headers and variables at their providers."
          destructiveLabel="Sign out everywhere"
          onConfirm={() => { setConfirming(false); if (!revoke.isPending) revoke.mutate(undefined) }}
        />}
      </ConfirmAlert>
    </>
  )
}

type Method = "oauth" | "header" | "env"
type ConnectionDraft = { method: Method; url: string; label: string; clientID: string; clientSecret: string; header: string; value: string; variable: string }

export function AddConnection({ callbackURL, initialURL, remote, installed, onDone, crewReturn }: { callbackURL: string; initialURL: string; remote: Connection[]; installed: InstalledServer[]; onDone: () => void; crewReturn?: string }) {
  const queryClient = useQueryClient()
  const [method, setMethod] = useState<Method>("oauth")
  const [url, setURL] = useState(initialURL)
  const [tried, setTried] = useState(false)
  const [label, setLabel] = useState("")
  const [clientID, setClientID] = useState("")
  const [clientSecret, setClientSecret] = useState("")
  const [header, setHeader] = useState("Authorization")
  const [value, setValue] = useState("")
  const [variable, setVariable] = useState("")
  const add = useIntent({
    scope: addingConnection,
    request: async ({ method, url, label, clientID, clientSecret, header, value, variable }: ConnectionDraft) => {
      if (method === "oauth" && crewReturn) return signIn({ url, label, client_id: clientID, client_secret: clientSecret, return_to: crewReturn })
      const modules = installed.find((server) => server.url === url.trim().replace(/\/+$/, ""))?.modules
      if (method === "oauth") return openConnectionsLogin({ url, label, client_id: clientID, client_secret: clientSecret, modules })
      if (method === "env") await api("/api/mcp/credentials", { body: { kind: "env", label, values: { [variable]: value } } })
      else await api("/api/mcp/credentials", { body: { kind: "header", url, label, values: { [header]: value } } })
    },
    accepted: async (_, { method, variable, label, header }) => {
      if (method === "oauth") return
      hud.success(method === "env" ? `Saved ${variable} as ${label}. Local servers use it with credential = "${label}".` : `Saved the ${header} header for every machine.`)
      await queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
      onDone()
    },
    failed: () => { /* The form keeps the draft and shows the server’s rejection. */ },
  })
  const taken = loginsFor(url.trim().replace(/\/+$/, ""), remote).map((connection) => connection.label)
  // Saving under an existing label replaces that login (it is how Reconnect works), so a second login needs its own name.
  const duplicate = (method === "oauth" || method === "header" && Boolean(crewReturn)) && taken.length > 0 && (!label.trim() || taken.includes(label.trim()))
  function submit(event: FormEvent) {
    event.preventDefault()
    setTried(true)
    if (duplicate || add.isPending) return
    add.mutate({ method, url, label, clientID, clientSecret, header, value, variable })
  }
  return (
    <SheetContent>
      <SheetTitle>{initialURL ? "Add login" : "Add connection"}</SheetTitle>
      <SheetDescription>{crewReturn ? "Save the login, then turn on access for this agent." : initialURL ? `Create another sign-in for ${serverName(initialURL)}.` : "Choose how agents on the mesh can use this server."}</SheetDescription>
      {crewReturn && <RegistryServerPicker onPick={(name, endpoint) => { setLabel(name); setURL(endpoint) }} />}
      <form className="flex flex-col gap-(--s4)" onSubmit={submit}>
        <FieldGrid>
          <Field>
            <FieldLabel htmlFor="mcp-label">Alias</FieldLabel>
            <Input id="mcp-label" required={method === "env"} autoFocus={Boolean(initialURL)} maxLength={256}
              placeholder={method === "env" ? "Name used by local servers" : method === "oauth" && taken.length > 0 ? "e.g. Client workspace" : "Defaults to the host"} value={label} onChange={(event) => setLabel(event.target.value)} />
          </Field>
          {initialURL ? <p className="text-(length:--fs-sm) text-(--fg2)">OAuth sign-in</p> : (
            <SegmentedControl aria-label="Connection method" value={[method]} onValueChange={(values) => {
              if (values[0] === "oauth" || values[0] === "header" || values[0] === "env") setMethod(values[0])
            }}>
              <SegmentedControlItem value="oauth">Sign in</SegmentedControlItem>
              <SegmentedControlItem value="header">Token header</SegmentedControlItem>
              {!crewReturn && <SegmentedControlItem value="env">Variable</SegmentedControlItem>}
            </SegmentedControl>
          )}
          {method !== "env" && (
            <Field>
              <FieldLabel htmlFor="mcp-url">Server URL</FieldLabel>
              <Input id="mcp-url" type="url" required readOnly={Boolean(initialURL)} list="mcp-installed" placeholder={installed.length > 0 ? "Pick an installed server or paste a URL" : "https://api.githubcopilot.com/mcp/"} value={url} onChange={(event) => setURL(event.target.value)} />
              <datalist id="mcp-installed">{installed.map((server) => <option key={server.url} value={server.url}>{`${server.name} · in ${server.projects.join(", ")}`}</option>)}</datalist>
            </Field>
          )}
          {method === "env" ? (
            <>
              <Field>
                <FieldLabel htmlFor="mcp-variable">Variable</FieldLabel>
                <Input id="mcp-variable" required pattern="[A-Za-z_][A-Za-z0-9_]*" placeholder="GITHUB_PERSONAL_ACCESS_TOKEN" value={variable} onChange={(event) => setVariable(event.target.value)} />
              </Field>
              <Field>
                <FieldLabel htmlFor="mcp-variable-value">Value</FieldLabel>
                <Input id="mcp-variable-value" type="password" autoComplete="off" required value={value} onChange={(event) => setValue(event.target.value)} />
              </Field>
            </>
          ) : method === "oauth" ? (
            <details className="space-y-(--s3) text-(length:--fs-sm)">
              <summary className="cursor-pointer text-(--fg2)">Advanced OAuth settings</summary>
              <Field>
                <FieldLabel htmlFor="mcp-client">Client ID</FieldLabel>
                <Input id="mcp-client" placeholder="Optional. Otherwise registered automatically." value={clientID} onChange={(event) => setClientID(event.target.value)} />
              </Field>
              {clientID && (
                <Field>
                  <FieldLabel htmlFor="mcp-client-secret">Client secret</FieldLabel>
                  <Input id="mcp-client-secret" type="password" autoComplete="off" placeholder="Only for confidential clients" value={clientSecret} onChange={(event) => setClientSecret(event.target.value)} />
                </Field>
              )}
              {clientID && callbackURL && <p className="break-all text-(--fg2)">Register <code>{callbackURL}</code> as the redirect URL with the OAuth app.</p>}
            </details>
          ) : (
            <>
              <Field>
                <FieldLabel htmlFor="mcp-header">Header</FieldLabel>
                <Input id="mcp-header" required value={header} onChange={(event) => setHeader(event.target.value)} />
              </Field>
              <Field>
                <FieldLabel htmlFor="mcp-value">Value</FieldLabel>
                <Input id="mcp-value" type="password" autoComplete="off" required placeholder="Bearer …" value={value} onChange={(event) => setValue(event.target.value)} />
              </Field>
            </>
          )}
        </FieldGrid>
        {tried && duplicate && <FieldError>{label.trim() ? `A login named ${label.trim()} exists. Choose another name.` : "Name this login so you can tell it apart from the others."}</FieldError>}
        {add.error && <FieldError>{add.input?.method === "oauth" ? "Couldn’t open sign-in: " : "Couldn’t save the connection: "}{errorText(add.error)} {traceOf(add.error) && <code>{traceOf(add.error)}</code>}</FieldError>}
        <SheetActions>
          <Pending pending={add.isPending}><Button type="submit" variant="primary">{method === "oauth" ? "Sign in…" : "Save"}</Button></Pending>
          {add.error && <Button type="submit" variant="ghost">Retry</Button>}
        </SheetActions>
      </form>
    </SheetContent>
  )
}

function RegistryServerPicker({ onPick }: { onPick: (name: string, url: string) => void }) {
  const [text, setText] = useState("")
  const [since, setSince] = useState(Date.now)
  const search = useSettled(text.trim())
  const enabled = search.length >= 2 && search === text.trim()
  const catalog = useQuery({ ...catalogQuery(search), enabled })
  const results = enabled && !catalog.isPlaceholderData
    ? (catalog.data?.items ?? []).flatMap((item) => item.server?.type === "http" && item.server.url
      ? [{ name: item.name, publisher: item.publisher, url: item.server.url }]
      : []).slice(0, 5)
    : []
  return (
    <Field>
      <FieldLabel htmlFor="crew-mcp-search">Find a server in the MCP Registry</FieldLabel>
      <Input id="crew-mcp-search" value={text} onChange={(event) => { setText(event.target.value); setSince(Date.now()) }} />
      {enabled && (catalog.isError || catalog.data?.sources.some((source) => source.name === "MCP Registry" && source.error))
        ? <p role="status">Registry unavailable. Enter the server URL below.</p>
        : enabled && (catalog.isPending || catalog.isPlaceholderData) ? <Working label="Searching registry" since={since} />
        : enabled && results.length === 0 ? <p role="status">No matching remote servers.</p> : null}
      {results.length > 0 && <ul>{results.map((result) => (
        <li key={result.url}><Word onClick={() => { onPick(result.name, result.url); setText("") }}>{result.name} · {result.publisher}</Word></li>
      ))}</ul>}
    </Field>
  )
}
