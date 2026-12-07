import { Check, ChevronDown } from "lucide-react"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import type { ProjectMCP } from "@/lib/api-types"
import { cn } from "@/lib/utils"
import { useEffect, useRef, useState } from "react"
import { FieldError } from "@/components/kit/forms"
import { Button, buttonVariants } from "@/components/ui/button"
import { loginsFor, startSignIn, waitForSignIn, type Connection } from "@/features/settings/connections-model"
import { errorText } from "@/lib/api"

function providerURL(value: string) {
  const url = new URL(value)
  if ((url.protocol !== "http:" && url.protocol !== "https:") || url.username || url.password) {
    throw new Error("The provider returned an invalid sign-in link.")
  }
  return url.href
}

export function useProjectSignIn(refresh: () => Promise<unknown>) {
  const [pending, setPending] = useState<{ name: string; authorizeURL?: string }>()
  const [error, setError] = useState("")
  const active = useRef<AbortController | null>(null)
  useEffect(() => () => active.current?.abort(), [])

  async function connect(name: string, url: string, label: string, onConnected?: (id: string) => void) {
    // A docked web app keeps about:blank in its own window; only an outside URL reaches the system browser.
    const docked = matchMedia("(display-mode: standalone)").matches
    const tab = docked ? null : window.open("about:blank", "_blank")
    if (tab) tab.opener = null
    const request = new AbortController()
    active.current = request
    setError("")
    setPending({ name })
    function openProvider(authorizeURL: string) {
      if (tab && !tab.closed) return void (tab.location.href = authorizeURL)
      if (docked) window.open(authorizeURL, "_blank", "noopener,noreferrer")
      setPending({ name, authorizeURL })
    }
    try {
      const started = await startSignIn({ url, label })
      request.signal.throwIfAborted()
      openProvider(providerURL(started.authorize_url))
      const id = await waitForSignIn(started.login, request.signal)
      await refresh()
      notify(id)
    } catch (error) {
      if (!request.signal.aborted) setError(errorText(error))
    }
    tab?.close()
    if (!request.signal.aborted) setPending(undefined)

    function notify(id: string) {
      if (!request.signal.aborted) onConnected?.(id)
    }
  }

  const cancel = () => {
    active.current?.abort()
    setPending(undefined)
  }
  return { pending, error, connect, cancel }
}

export function ProjectSignInStatus({ signIn }: { signIn: ReturnType<typeof useProjectSignIn> }) {
  const { pending, error, cancel } = signIn
  return (
    <>
      {error && <FieldError>{error}</FieldError>}
      {pending && (
        <div className="flex flex-wrap items-center gap-(--s3)">
          <p role="status" className="wrap-anywhere text-(--fg2)">Waiting for {pending.name} sign-in…</p>
          {pending.authorizeURL && <a href={pending.authorizeURL} target="_blank" rel="noopener noreferrer" className={buttonVariants({ size: "sm" })}>Open sign-in link</a>}
          <Button type="button" size="sm" onClick={cancel}>Cancel sign-in</Button>
        </div>
      )}
    </>
  )
}

export function ServerLogin({ server, url, credentials, canConnect, signIn, busy, onChoose }: {
  server: ProjectMCP
  url: string
  credentials: Connection[]
  canConnect: boolean
  signIn: ReturnType<typeof useProjectSignIn>
  busy?: boolean
  onChoose: (id: string, afterSignIn?: boolean) => void
}) {
  const [alias, setAlias] = useState<string>()
  const logins = loginsFor(url, credentials)
  const plugin = server.source === "plugin"
  const scoped = plugin && server.project_login
  const candidate = logins.find((login) => login.id === server.login) ?? (scoped ? undefined : logins[0])
  const current = candidate && (!plugin || scoped || candidate.plugins.includes(server.module ?? "")) ? candidate : undefined
  const expired = current?.status === "needs_login"
  const state = current ? current.label + (expired ? " · Needs sign-in" : "")
    : scoped ? "Login unavailable" : logins.length ? "Choose login" : "Sign in…"
  const disabled = Boolean(signIn.pending) || busy || !canConnect
  const duplicate = logins.some((login) => login.label.toLowerCase() === alias?.trim().toLowerCase())
  function connect(label: string) {
    setAlias(undefined)
    void signIn.connect(server.name, url, label, (id) => onChoose(id, true))
  }
  if (plugin && !server.module) return <span className="text-(--fg2)">Update AgentPack to choose a login</span>
  if (busy) return <span role="status" className="text-(--fg2)">Saving login…</span>
  if (signIn.pending?.name === server.name) return null
  if (!canConnect) return <span className="text-(--fg2)">Login status unavailable</span>
  if (alias !== undefined) return (
    <div className="flex flex-wrap items-center gap-(--s2)">
      <Input aria-label="Workspace or account label" placeholder="Workspace or account label" autoFocus value={alias} maxLength={256}
        onChange={(event) => setAlias(event.target.value)} onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault()
            if (alias.trim() && !duplicate && !disabled) connect(alias.trim())
          }
        }} />
      <Button type="button" size="sm" disabled={!alias.trim() || duplicate || disabled} onClick={() => connect(alias.trim())}>Continue to sign-in</Button>
      <Button type="button" size="sm" variant="ghost" onClick={() => setAlias(undefined)}>Cancel</Button>
      {duplicate && <FieldError>A login already uses this label.</FieldError>}
    </div>
  )
  if (!logins.length && !scoped) return <Button type="button" size="sm" disabled={disabled} onClick={() => setAlias("")}>Sign in…</Button>
  return (
    <Menu>
      <MenuTrigger render={<Button type="button" variant="ghost" size="sm" disabled={disabled} aria-label={`${server.name} login: ${state}`} className={cn("text-(--fg2)", (expired || !current) && "text-(--warn-word)")} />}>
        <span className="max-w-56 truncate" title={state}>{state}</span>
        <ChevronDown aria-hidden className="size-3" />
      </MenuTrigger>
      <MenuContent align="end">
        {logins.map((login) => (
          <MenuItem key={login.id} onClick={() => onChoose(login.id)} icon={<Check aria-hidden className={cn("size-3.5", login.id !== current?.id && "invisible")} />}>
            {login.label}{login.status === "needs_login" && " · Needs sign-in"}
          </MenuItem>
        ))}
        {logins.length > 0 && <DropdownMenuSeparator />}
        {expired && <MenuItem onClick={() => connect(current.label)}>Reconnect…</MenuItem>}
        <MenuItem onClick={() => setAlias("")}>Add account…</MenuItem>
      </MenuContent>
    </Menu>
  )
}
