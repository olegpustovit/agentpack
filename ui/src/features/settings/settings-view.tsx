import { lazy, Suspense, useEffect, useState, useSyncExternalStore } from "react"
import { useQuery } from "@tanstack/react-query"
import { useRouterState } from "@tanstack/react-router"
import { Pending, RowSkeleton } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { identityQuery } from "@/features/machines/queries"
import { statusQuery } from "@/features/status/queries"
import { Chapter } from "@/features/system/system-page"
import { Disclosure, Group, OnOff, Row, Word, Words } from "@/features/system/row"
import { terminalPool } from "@/features/terminal/pool"
import { screenReaderEnabled, setScreenReaderEnabled } from "@/features/terminal/screen-reader"
import { useGatewayActions } from "./actions"
import { AgentDefaultsRows } from "./agent-rows"
import { issuesQuery } from "./diagnostics-model"
import { NotificationRows } from "./push-rows"
import { allowListLabel } from "./model"
import { LoadError } from "./panes"
import { PublicAccessRows } from "./public-access"
import { settingsQuery } from "./queries"
import { applyTheme, currentTheme, type Theme } from "./theme"
import { Vault } from "./connections-pane"

export { ExpiredSignIns as Attention } from "./vault-agents"

const DiagnosticsPane = lazy(() => import("./diagnostics-pane").then((module) => ({ default: module.DiagnosticsPane })))

// Change one thing, rarely: one list, no sub-pages.
export function SettingsSection() {
  return (
    <Chapter id="settings" title="Settings">
      <Appearance />
      <div id="agents" className="scroll-mt-(--s5)"><Group title="New chats"><AgentDefaultsRows /></Group></div>
      <div id="notifications" className="scroll-mt-(--s5)"><Group title="Notifications"><NotificationRows /></Group></div>
      <div id="vault" className="scroll-mt-(--s5)"><Vault /></div>
      <Sharing />
      <Problems />
      <Account />
    </Chapter>
  )
}

const dark = () => window.matchMedia("(prefers-color-scheme: dark)")
const subscribe = (notify: () => void) => {
  const preference = dark()
  preference.addEventListener("change", notify)
  return () => preference.removeEventListener("change", notify)
}

function Appearance() {
  const [theme, setTheme] = useState<Theme>(currentTheme)
  const [screenReader, setScreenReader] = useState(screenReaderEnabled)
  useSyncExternalStore(subscribe, () => dark().matches)
  return (
    <Group title="This browser">
      <Row label="Theme">
        <Words label="Theme" value={theme} items={[["system", "Auto"], ["light", "Light"], ["dark", "Dark"]]} onChange={(next) => { applyTheme(next); setTheme(next) }} />
      </Row>
      <Row label="Screen reader terminal">
        <OnOff label="Screen reader terminal" on={screenReader} onChange={(on) => {
          setScreenReaderEnabled(on)
          setScreenReader(on)
          // The mode is chosen when a terminal opens; open sessions reconnect with it on return.
          terminalPool.disposeAll()
        }} />
      </Row>
    </Group>
  )
}

function Sharing() {
  const settings = useQuery(settingsQuery)
  const { sharing } = useGatewayActions()
  if (!settings.data) return settings.error ? <Group title="Network"><LoadError what="sharing" error={settings.error} retry={() => void settings.refetch()} /></Group> : <div id="sharing"><RowSkeleton /></div>
  const enabled = (sharing.isPending ? sharing.input : undefined) ?? settings.data.sharing_enabled
  const canManage = settings.data.can_manage !== false
  const access = settings.data.public
  return (
    <div id="sharing" className="scroll-mt-(--s5)">
      <Group title="Network">
        <Row label="Tailscale" note={enabled ? allowListLabel(settings.data.allowed_peers) : undefined}>
          <OnOff label="Tailscale sharing" on={enabled} busy={sharing.isPending} onChange={canManage ? (on) => sharing.mutate(on) : undefined} />
        </Row>
        {access && (
          <Disclosure label="Public access" value={access.enabled ? "On" : "Off"} note={access.enabled ? access.origin : access.candidate ? "A proxy forwards here: check the address" : undefined}>
            <PublicAccessRows access={access} canManage={canManage} />
          </Disclosure>
        )}
      </Group>
    </div>
  )
}

function Problems() {
  const issues = useQuery(issuesQuery("open"))
  const linked = useRouterState({ select: (state) => state.location.hash === "problems" || Boolean((state.location.search as { issue?: string }).issue) })
  const [open, setOpen] = useState(false)
  useEffect(() => { if (linked) setOpen(true) }, [linked])
  const count = issues.data?.length ?? 0
  return (
    <div id="problems" className="scroll-mt-(--s5)">
      <Group title="Problems">
        {issues.error && <LoadError what="problems" error={issues.error} retry={() => void issues.refetch()} />}
        {issues.isPending && <RowSkeleton />}
        {issues.data && <Row label={count ? `${count} open` : "None"}>
          {count > 0 && <Word aria-expanded={open} onClick={() => setOpen(!open)}>{open ? "Hide" : "Show"}</Word>}
        </Row>}
        {open && <Suspense fallback={<RowSkeleton lines={2} />}><DiagnosticsPane /></Suspense>}
      </Group>
    </div>
  )
}

function Account() {
  const identity = useQuery(identityQuery).data
  const status = useQuery(statusQuery).data
  const settings = useQuery(settingsQuery).data
  const { signOut } = useGatewayActions()
  const [confirm, setConfirm] = useState(false)
  const email = status?.email || identity?.auth || ""
  return (
    <Group title="Account">
      <Row label={email || "Signed in"} note={identity && settings && `agentpack ${identity.node.version} · ${settings.platform}`}>
        <Pending pending={signOut.isPending && signOut.input === "current"}><Word onClick={() => { if (!signOut.isPending) signOut.mutate("current") }}>Sign out</Word></Pending>
      </Row>
      <Row label="Every browser and connected assistant">
        <Pending pending={signOut.isPending && signOut.input === "all"}><Word onClick={() => setConfirm(true)}>Sign out everywhere…</Word></Pending>
      </Row>
      <ConfirmAlert open={confirm} onOpenChange={setConfirm}>
        <ConfirmAlertContent
          title="Sign out everywhere?"
          description={`End every login for ${email || "this account"} on every browser, including connected assistants. Agents keep running.`}
          destructiveLabel="Sign out everywhere"
          onConfirm={() => { setConfirm(false); if (!signOut.isPending) signOut.mutate("all") }}
        />
      </ConfirmAlert>
    </Group>
  )
}
