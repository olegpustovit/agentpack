import { useEffect, useState, type FormEvent, type ReactNode } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { getRouteApi } from "@tanstack/react-router"
import { Field, FieldError, FieldGrid, FieldLabel } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useEventsConnected } from "@/features/events/use-events"
import { api, ApiError, errorText } from "@/lib/api"
import { hud } from "@/lib/hud"
import { useMachineQueries, useMachines } from "@/features/machines/queries"
import { projectsQuery } from "@/features/sessions/queries"
import { connectionsQuery, installedServers, loginsFor, serverName, signInOutcome, startSignIn, type Connection, type InstalledServer } from "./connections-model"
import { LoadError } from "./panes"
import { SignInSheet, VaultAgents } from "./vault-agents"
import { Word } from "@/features/system/row"
import { harnessName } from "@/lib/format"
import { GitIdentities, type GitSheet } from "@/features/git-identities/vault"
import { AGENTS_MODULE, secretReach, sharedSignInsQuery, vaultAgents } from "./vault-model"
import { SecretSheet } from "./vault-secrets"

const route = getRouteApi("/_app/system")
const returningConnectionKey = "agentpack.mcp.returning-connection"

function returningConnection() {
  try {
    return sessionStorage.getItem(returningConnectionKey) || undefined
  } catch {
    return undefined
  }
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

type LoginFeedback = { message: string; retry?: boolean; pending?: boolean }
const callbackMessages = {
  denied: "The server declined sign-in.",
  expired: "This sign-in link expired or was already used.",
  canceled: "Sign-in canceled.",
}

// Everything stored for agents, by name, with one Add.
export function Vault() {
  const [adding, setAdding] = useState<string>()
  const [signingIn, setSigningIn] = useState<string>()
  const [gitSheet, setGitSheet] = useState<GitSheet>()
  const [addingSecret, setAddingSecret] = useState(false)
  const shared = useQuery(sharedSignInsQuery).data ?? []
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
  const outcome = useQuery({
    queryKey: ["mcp-credential-login", login],
    queryFn: ({ signal }) => signInOutcome(login ?? "", signal),
    enabled: Boolean(login) && !reported,
    retry: false,
    staleTime: Infinity,
    refetchInterval: (query) => query.state.data?.status === "pending" ? 1_000 : false,
  })
  const connected = outcome.data?.status === "connected" && !reported
  useEffect(() => {
    if (connected) void queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
  }, [connected, queryClient])
  const add = (
    <Menu>
      <MenuTrigger render={<Word className="font-semibold underline decoration-2 underline-offset-4">Add</Word>} />
      <MenuContent align="end" className="w-max">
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
    <section aria-label="Vault" className="min-w-0 pt-(--s5)">
      <div className="flex items-end gap-(--s4)">
        <h3 className="min-w-0 flex-1 pb-(--s2) text-(length:--t-meta) text-(--text2)">Vault</h3>
        {add}
      </div>
      <VaultAgents onSignIn={setSigningIn} />
      <GitIdentities sheet={gitSheet} setSheet={setGitSheet} />
      {children}
      <Sheet open={signingIn !== undefined} onOpenChange={(open) => !open && setSigningIn(undefined)}>
        {signingIn && <SignInSheet key={signingIn} harness={signingIn} />}
      </Sheet>
      <Sheet open={addingSecret} onOpenChange={setAddingSecret}>
        {addingSecret && <SecretSheet taken={secrets} onDone={() => setAddingSecret(false)} />}
      </Sheet>
    </section>
  )
  if (connections.error) return frame(<LoadError what="MCP connections" error={connections.error} retry={() => void connections.refetch()} />)
  if (!connections.data) return frame(null)
  const remote = connections.data.credentials.filter((connection) => connection.match)
  const servers = [...new Set(remote.map((connection) => connection.match))]
  const local = connections.data.credentials.filter((connection) => !connection.match)
  const unsigned = installed.filter((server) => !servers.includes(server.url))
  const targetID = outcome.data?.credential_id ?? connection ?? (reported === "expired" ? returning : undefined)
  const target = remote.find((credential) => credential.id === targetID && credential.kind === "oauth")
  const reason = reported ?? (outcome.error instanceof ApiError && outcome.error.status === 404 ? "expired" : undefined)
  const feedback: LoginFeedback | undefined =
    reason ? { message: callbackMessages[reason], retry: true }
      : connected ? { message: "Signed in on the mesh." }
        : outcome.data?.status === "failed" || outcome.error ? { message: "Sign-in didn't complete.", retry: true }
          : login ? { message: "Finishing sign-in…", pending: true } : undefined
  function dismissFeedback() {
    try {
      sessionStorage.removeItem(returningConnectionKey)
    } catch {
      // The row remains addressable through the return URL when storage is off.
    }
    void navigate({ replace: true, search: (previous) => ({ ...previous, callback: undefined, oauth_login: undefined, connection: undefined }) })
  }
  const oauth = connections.data.credentials.some((connection) => connection.kind === "oauth")
  return frame(
    <>
      {feedback && !target && <p className="flex flex-wrap items-center gap-(--s4) text-(length:--t-body)" role={feedback.retry ? "alert" : "status"}>
        {feedback.message}
        {feedback.retry && <Word onClick={() => { dismissFeedback(); setAdding("") }}>Try again</Word>}
        <Word onClick={dismissFeedback}>{feedback.pending ? "Dismiss" : "Done"}</Word>
      </p>}
      <ul>
        {unsigned.map((server) => <InstalledRow key={server.url} server={server} />)}
        {servers.flatMap((match) => loginsFor(match, remote).map((connection, index, logins) => (
          <ConnectionRow key={connection.id} connection={connection} single={logins.length === 1} first={index === 0}
            feedback={target?.id === connection.id ? feedback : undefined} dismissFeedback={dismissFeedback} />
        )))}
        {local.map((connection) => <ConnectionRow key={connection.id} connection={connection} single />)}
      </ul>
      {oauth && <RevokeAll />}
      <Sheet open={adding !== undefined} onOpenChange={(open) => !open && setAdding(undefined)}>
        {adding !== undefined && <AddConnection key={adding} initialURL={adding} remote={remote} installed={installed} callbackURL={connections.data.callbackURL} onDone={() => setAdding(undefined)} />}
      </Sheet>
    </>,
    local.map((secret) => secret.label),
  )
}

function ConnectionRow({ connection, single, first = false, feedback, dismissFeedback }: { connection: Connection; single: boolean; first?: boolean; feedback?: LoginFeedback; dismissFeedback?: () => void }) {
  const queryClient = useQueryClient()
  const [removing, setRemoving] = useState(false)
  const [revoking, setRevoking] = useState("")
  const [replacing, setReplacing] = useState(false)
  const secret = connection.kind === "env"
  const refresh = () => queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
  const remove = useMutation<unknown, Error, void>({
    mutationFn: () => api(`/api/mcp/credentials/${encodeURIComponent(connection.id)}`, { method: "DELETE" }),
    onSuccess: () => {
      hud.success(`Removed ${connection.label} on every machine.`)
      void refresh()
    },
    onError: (error) => hud.error(`Couldn't remove ${connection.label}: ${errorText(error)}`, () => remove.mutate()),
  })
  const revoke = useMutation<unknown, Error, string>({
    mutationFn: (module) => api(`/api/mcp/credentials/${encodeURIComponent(connection.id)}/approvals`, { method: "DELETE", body: { module } }),
    onSuccess: () => void refresh(),
    onError: (error, module) => hud.error(`Couldn't revoke ${module}: ${errorText(error)}`, () => revoke.mutate(module)),
  })
  const reconnect = useMutation<void, Error, void>({
    mutationFn: () => openConnectionsLogin({ url: connection.match, label: connection.label }, connection.id),
    onError: (error) => hud.error(`Couldn't reconnect ${connection.label}: ${errorText(error)}`, () => reconnect.mutate()),
  })
  const problem = connection.status === "needs_login"
  const kind = { oauth: "Signed in", header: "Token header" }[connection.kind] ?? connection.kind
  const plugins = connection.plugins.filter((module) => module !== AGENTS_MODULE).map((module) => module.split("/").pop() ?? module)
  const moduleName = (module: string) => (module === AGENTS_MODULE ? "agent access" : module.split("/").pop())
  return (
    <li ref={feedback ? (element) => element?.scrollIntoView({ block: "nearest" }) : undefined} className="group/row flex min-h-(--row-h-2) min-w-0 flex-wrap items-center gap-x-(--s4)">
      <div className="min-w-0 flex-1">
        <p className="text-(length:--t-body) wrap-anywhere">{connection.label}</p>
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
          <span role={feedback.retry ? "alert" : "status"}>{feedback.message}</span>
          {feedback.retry && <Word disabled={reconnect.isPending} onClick={() => reconnect.mutate()}>Try again</Word>}
          <Word onClick={dismissFeedback}>{feedback.pending ? "Dismiss" : "Done"}</Word>
        </div>}
      </div>
      {problem && connection.kind === "oauth" && !feedback && (
        <Word className="font-semibold underline decoration-2 underline-offset-4" disabled={reconnect.isPending} onClick={() => reconnect.mutate()}>Reconnect</Word>
      )}
      <Menu>
        <MenuTrigger render={<RowMoreButton aria-label={`${connection.label} actions`} className="opacity-100 data-popup-open:opacity-100" />} />
        <MenuContent align="end" className="w-max">
          {connection.kind === "oauth" && <MenuItem onClick={() => reconnect.mutate()}>Reconnect…</MenuItem>}
          {secret && <MenuItem onClick={() => setReplacing(true)}>Replace values…</MenuItem>}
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
      <Sheet open={replacing} onOpenChange={setReplacing}>
        {replacing && <SecretSheet secret={connection} onDone={() => setReplacing(false)} />}
      </Sheet>
      <ConfirmAlert open={removing} onOpenChange={setRemoving}>
        {removing && <ConfirmAlertContent
          title={connection.match ? `Remove the ${serverName(connection.match)} login “${connection.label}”?` : `Remove “${connection.label}”?`}
          description={secret
            ? "Every machine stops receiving these variables at the next start. Copies already printed or replicated are not erased: rotate the values at their providers."
            : first && !single
            ? "Agents on every machine lose this login at their next launch, and the next login becomes the default. A signed-in token is also revoked where the server supports it."
            : "Agents on every machine lose this login at their next launch. A signed-in token is also revoked where the server supports it."}
          destructiveLabel="Remove"
          onConfirm={() => { setRemoving(false); remove.mutate() }}
        />}
      </ConfirmAlert>
    </li>
  )
}

// A remote server a project installed that has no login yet: agents cannot sign in from a chat, so Vault offers it.
function InstalledRow({ server }: { server: InstalledServer }) {
  const signIn = useMutation<void, Error, void>({
    mutationFn: () => openConnectionsLogin({ url: server.url, label: server.name, modules: server.modules }),
    onError: (error) => hud.error(`Couldn't sign in to ${server.name}: ${errorText(error)}`, () => signIn.mutate()),
  })
  return (
    <li className="flex min-h-(--row-h-2) min-w-0 items-center gap-(--s4)">
      <div className="min-w-0 flex-1">
        <p className="truncate text-(length:--t-body)">{server.name}</p>
        <p className="truncate text-(length:--t-meta) text-(--text2)">{`not signed in · ${new URL(server.url).host}`}</p>
      </div>
      <Word className="font-semibold underline decoration-2 underline-offset-4" aria-label={`Sign in to ${server.name}`} disabled={signIn.isPending} onClick={() => signIn.mutate()}>Sign in</Word>
    </li>
  )
}

// After a machine leaves the mesh it keeps the tokens it received; revoking them makes every login sign in again.
function RevokeAll() {
  const queryClient = useQueryClient()
  const [confirming, setConfirming] = useState(false)
  const revoke = useMutation<{ revoked: number }, Error, void>({
    mutationFn: () => api<{ revoked: number }>("/api/mcp/credentials/revoke-all", { method: "POST" }),
    onSuccess: ({ revoked }) => {
      hud.success(`Signed out of ${revoked} login${revoked === 1 ? "" : "s"}. Reconnect each one to use it again.`)
      void queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
    },
    onError: (error) => hud.error(`Couldn't sign out of the logins: ${errorText(error)}`, () => revoke.mutate()),
  })
  return (
    <>
      <Menu>
        <MenuTrigger render={<Word className="text-(length:--t-meta) text-(--text2)">MCP logins…</Word>} />
        <MenuContent align="end" className="w-max">
          <MenuItem danger disabled={revoke.isPending} onClick={() => setConfirming(true)}>Sign out of all OAuth logins…</MenuItem>
        </MenuContent>
      </Menu>
      <ConfirmAlert open={confirming} onOpenChange={setConfirming}>
        {confirming && <ConfirmAlertContent
          title="Sign out of all MCP logins?"
          description="Sign out of this account’s OAuth logins on every machine and revoke their tokens where the provider supports it. Use this after removing a machine, which keeps the logins it received. Rotate token headers and variables at their providers."
          destructiveLabel="Sign out everywhere"
          onConfirm={() => { setConfirming(false); revoke.mutate() }}
        />}
      </ConfirmAlert>
    </>
  )
}

type Method = "oauth" | "header" | "env"

function AddConnection({ callbackURL, initialURL, remote, installed, onDone }: { callbackURL: string; initialURL: string; remote: Connection[]; installed: InstalledServer[]; onDone: () => void }) {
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
  const add = useMutation<void, Error, void>({
    mutationFn: async () => {
      const modules = installed.find((server) => server.url === url.trim().replace(/\/+$/, ""))?.modules
      if (method === "oauth") return openConnectionsLogin({ url, label, client_id: clientID, client_secret: clientSecret, modules })
      if (method === "env") await api("/api/mcp/credentials", { body: { kind: "env", label, values: { [variable]: value } } })
      else await api("/api/mcp/credentials", { body: { kind: "header", url, label, values: { [header]: value } } })
    },
    onSuccess: () => {
      if (method === "oauth") return
      hud.success(method === "env" ? `Saved ${variable} as ${label}. Local servers use it with credential = "${label}".` : `Saved the ${header} header for every machine.`)
      void queryClient.invalidateQueries({ queryKey: ["mcp-credentials"] })
      onDone()
    },
  })
  const taken = loginsFor(url.trim().replace(/\/+$/, ""), remote).map((connection) => connection.label)
  // Saving under an existing label replaces that login (it is how Reconnect works), so a second login needs its own name.
  const duplicate = method === "oauth" && taken.length > 0 && (!label.trim() || taken.includes(label.trim()))
  function submit(event: FormEvent) {
    event.preventDefault()
    setTried(true)
    if (duplicate) return
    add.mutate()
  }
  return (
    <SheetContent>
      <SheetTitle>{initialURL ? "Add login" : "Add connection"}</SheetTitle>
      <SheetDescription>{initialURL ? `Create another sign-in for ${serverName(initialURL)}.` : "Choose how agents on the mesh can use this server."}</SheetDescription>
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
              <SegmentedControlItem value="env">Variable</SegmentedControlItem>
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
        {add.error && <FieldError>{errorText(add.error)}</FieldError>}
        <SheetActions>
          <Button type="submit" variant="primary" disabled={add.isPending}>{add.isPending ? method === "oauth" ? "Opening sign-in…" : "Saving…" : method === "oauth" ? "Sign in…" : "Save"}</Button>
        </SheetActions>
      </form>
    </SheetContent>
  )
}
