import { useEffect, useState } from "react"
import { Pending, RowSkeleton } from "@/components/kit/feedback"
import { LoadError } from "./panes"
import { LIMIT_WARN, loadNotifyPrefs, notificationPermission, saveNotifyPrefs, type AlertKind } from "@/features/shell/attention"
import { OnOff, Row, Word } from "@/features/system/row"
import { errorText, routeMissing } from "@/lib/api"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { currentPushSubscription, pushBlocker, pushBlockerText, subscribePush, testPush, unsubscribePush } from "./push"

function pushError(error: unknown): string {
  // An older gateway build has no push routes.
  if (routeMissing(error)) return "This gateway needs an update for push notifications."
  return errorText(error)
}

// What may interrupt me. One switch for this device (push where it can, the open tab otherwise), then which events.
export function NotificationRows() {
  const [permission, setPermission] = useState(notificationPermission)
  const [prefs, setPrefs] = useState(loadNotifyPrefs)
  const [more, setMore] = useState(false)
  const blocker = pushBlocker()
  const [subscription, setSubscription] = useState<PushSubscription | null | undefined>(undefined)
  const [loadError, setLoadError] = useState<Error>()
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    let live = true
    void currentPushSubscription().then(
      (found) => { if (live) setSubscription(found) },
      (error: Error) => { if (live) setLoadError(error) },
    )
    return () => { live = false }
  }, [attempt])
  const change = useIntent({
    scope: { id: "device-notifications" },
    request: async ({ permission }: { on: boolean; permission?: Promise<NotificationPermission> }) => {
      if (permission) return subscribePush(permission)
      await unsubscribePush()
      return null
    },
    accepted: setSubscription,
    failed: (error, input, retry) => {
      if (Notification.permission !== "denied") hud.error(`Couldn’t turn push ${input.on ? "on" : "off"}. ${pushError(error)}`, retry, error)
    },
  })
  const test = useIntent({
    request: testPush,
    accepted: () => hud.success("Test sent"),
    failed: (error, _, retry) => hud.error(`Couldn’t send a push test. ${pushError(error)}`, retry, error),
  })
  const ask = () => Notification.requestPermission().then((result) => { setPermission(result); return result })
  const on = (change.isPending ? change.input?.on : undefined) ?? (blocker ? permission === "granted" : Boolean(subscription))
  const toggle = (kind: AlertKind, label: string) => (
    <Row label={label} indent>
      <OnOff label={label} on={prefs[kind]} onChange={(next) => {
        const updated = { ...prefs, [kind]: next }
        saveNotifyPrefs(updated)
        setPrefs(updated)
      }} />
    </Row>
  )
  if (permission === "denied") return <Row label="Notifications blocked in this browser" note="Allow them in the browser's site settings, then reload." />
  if (permission === "unsupported") return <Row label="Not available here" note={blocker ? pushBlockerText[blocker] : undefined} />
  if (!blocker && loadError) return <LoadError what="notifications" error={loadError} retry={() => { setLoadError(undefined); setAttempt((n) => n + 1) }} />
  if (!blocker && subscription === undefined) return <RowSkeleton />
  return (
    <>
      <Row label="Notify this device" note={blocker ? "Only while a tab is open." : on ? "Arrives with every tab closed." : undefined}>
        <OnOff label="Notify this device" on={on} busy={change.isPending}
          // A tab permission cannot be taken back from the page, so there is no switch to turn off.
          onChange={blocker ? (on ? undefined : () => void ask()) : (next) => change.mutate({ on: next, permission: next ? ask() : undefined })} />
      </Row>
      {on && (
        <>
          {toggle("needs", "Needs you")}
          {toggle("finished", "Turn finishes")}
          {more && toggle("limit", `A limit drops below ${LIMIT_WARN}%`)}
          {more && toggle("offline", "A machine goes offline")}
          <Word aria-expanded={more} className="ms-(--s5)" onClick={() => setMore(!more)}>{more ? "Less" : "More"}</Word>
          {subscription && !blocker && <Pending pending={test.isPending}><Word className="ms-(--s4)" onClick={() => { if (!test.isPending) test.mutate(subscription) }}>Send test</Word></Pending>}
        </>
      )}
    </>
  )
}
