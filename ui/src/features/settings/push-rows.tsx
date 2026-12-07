import { useEffect, useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { FieldError } from "@/components/kit/forms"
import { LIMIT_WARN, loadNotifyPrefs, notificationPermission, saveNotifyPrefs, type AlertKind } from "@/features/shell/attention"
import { OnOff, Row, Word } from "@/features/system/row"
import { errorText, routeMissing } from "@/lib/api"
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
  useEffect(() => {
    let live = true
    void currentPushSubscription()
      .catch(() => null)
      .then((found) => { if (live) setSubscription(found) })
    return () => { live = false }
  }, [])
  const change = useMutation({
    mutationFn: async ({ permission }: { permission?: Promise<NotificationPermission> }) => {
      if (permission) return subscribePush(permission)
      await unsubscribePush()
      return null
    },
    onSuccess: setSubscription,
  })
  const test = useMutation({
    mutationFn: (target: PushSubscription) => testPush(target),
    onSuccess: () => hud.success("Test sent"),
  })
  const ask = () => Notification.requestPermission().then((result) => { setPermission(result); return result })
  const on = blocker ? permission === "granted" : Boolean(subscription)
  const failure = change.error ?? test.error
  const toggle = (kind: AlertKind, label: string) => (
    <Row label={label} indent>
      <OnOff label={label} on={prefs[kind]} onChange={(next) => {
        const updated = { ...prefs, [kind]: next }
        saveNotifyPrefs(updated)
        setPrefs(updated)
      }} />
    </Row>
  )
  if (permission === "denied") return <Row label="Blocked" note="Allow notifications in the browser's site settings, then reload." />
  if (permission === "unsupported") return <Row label="Not available here" note={blocker ? pushBlockerText[blocker] : undefined} />
  return (
    <>
      <Row label="Notify this device" note={blocker ? "Only while a tab is open." : on ? "Arrives with every tab closed." : undefined}
        detail={failure && <FieldError>{pushError(failure)}</FieldError>}>
        <OnOff label="Notify this device" on={on} busy={change.isPending}
          // A tab permission cannot be taken back from the page, so there is no switch to turn off.
          onChange={blocker ? (on ? undefined : () => void ask()) : (next) => change.mutate({ permission: next ? ask() : undefined })} />
      </Row>
      {on && (
        <>
          {toggle("needs", "Needs you")}
          {toggle("finished", "Turn finishes")}
          {more && toggle("limit", `A limit drops below ${LIMIT_WARN}%`)}
          {more && toggle("offline", "A machine goes offline")}
          <Word aria-expanded={more} className="ms-(--s5) text-(--text2)" onClick={() => setMore(!more)}>{more ? "Less" : "More"}</Word>
          {subscription && !blocker && <Word className="ms-(--s4) text-(--text2)" disabled={test.isPending} onClick={() => test.mutate(subscription)}>Send test</Word>}
        </>
      )}
    </>
  )
}
