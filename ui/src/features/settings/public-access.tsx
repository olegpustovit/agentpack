import { useState } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Check, X } from "lucide-react"
import { Working } from "@/components/kit/feedback"
import { FieldError, FormRow } from "@/components/kit/forms"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { OnOff, Row, Word } from "@/features/system/row"
import { errorText, request, traceOf } from "@/lib/api"
import type { PublicAccess } from "@/lib/api-types"
import { useIntent } from "@/lib/intent"
import { useCopied } from "@/lib/hud"
import { settingsQuery } from "./queries"

import { publicProbeResult } from "./model"

const checks = [
  ["reachable", "Reachable"],
  ["sign_in", "Sign-in required"],
  ["cookies", "Secure cookies"],
  ["mcp", "MCP sign-in works"],
] as const

function publicHost(origin: string): string {
  return origin.replace(/^https:\/\//, "")
}

export function PublicAccessRow({ access, canManage }: { access: PublicAccess; canManage: boolean }) {
  const queryClient = useQueryClient()
  const [verified, setVerified] = useState<{ requested: string; origin: string }>()
  const [typed, setTyped] = useState("")
  const [open, setOpen] = useState(false)
  const typedHost = typed.trim().replace(/^https?:\/\//, "").replace(/\/+$/, "")
  const origin = access.candidate ?? (access.catch_all && typedHost ? `https://${typedHost}` : undefined)
  const change = useIntent({
    scope: { id: "public-access" },
    request: async ({ action, address }: { action: "check" | "enable" | "disable"; address?: string }) => {
      const { res, text } = await request("/api/settings/public", {
        signal: AbortSignal.timeout(30_000),
        body: { enabled: action !== "disable", origin: address, ...(action === "check" ? { check_only: true } : {}) },
      })
      return { ...publicProbeResult(text, action), trace: res.headers.get("X-Agentpack-Trace") }
    },
    apply: ({ action }) => {
      if (action !== "disable") return
      const key = settingsQuery.queryKey
      void queryClient.cancelQueries({ queryKey: key })
      queryClient.setQueryData(key, (old) => old && { ...old, public: { ...access, enabled: false } })
      return () => queryClient.setQueryData(key, (old) => old && { ...old, public: access })
    },
    accepted: ({ status, verifiedOrigin, failure }, { action, address }) => {
      setVerified(action === "check" && address && verifiedOrigin && !failure ? { requested: address, origin: verifiedOrigin } : undefined)
      if (status) queryClient.setQueryData(settingsQuery.queryKey, (old) => old && { ...old, public: status })
      else if (action === "disable") {
        queryClient.setQueryData(settingsQuery.queryKey, (old) => old && { ...old, public: access })
        void queryClient.invalidateQueries({ queryKey: settingsQuery.queryKey })
      }
    },
    failed: () => {},
  })
  const checking = change.isPending && change.input?.action !== "disable"
  const shown = !change.isPending && (change.input?.address === origin || change.input?.action === "disable")
  const results = shown ? change.data?.checks : undefined
  const failure = shown ? change.data?.failure ?? (change.error && errorText(change.error)) : undefined
  const trace = shown ? change.data?.trace ?? traceOf(change.error) : undefined
  const checked = verified?.requested === origin ? verified : undefined
  const unavailable = access.pinned || !canManage
  const note = access.pinned
    ? <><code>AGENTPACK_PUBLIC_URL</code> manages this setting.</>
    : !canManage
      ? "Only the gateway owner can change public access."
      : access.enabled
        ? access.origin
        : checked
          ? `${publicHost(checked.origin)} passed its checks`
          : access.candidate
            ? "A proxy forwards here: check the address"
            : "Only this machine and your tailnet can reach it"
  function start(input: NonNullable<typeof change.input>) {
    if (change.isPending && change.input?.action === input.action && change.input.address === input.address) return
    change.mutate(input)
  }
  const setup = !access.enabled && !unavailable && (open || change.isPending || !!results || !!failure)
  const detail = (setup || failure) ? <div className="flex min-w-0 flex-col items-start gap-(--s3) py-(--s3)">
    {setup && access.catch_all && (
      <Input
        aria-label="Public address"
        placeholder="agentpack.example.com"
        value={typed}
        onChange={(event) => setTyped(event.currentTarget.value)}
        className="w-64 max-w-full"
      />
    )}
    {setup && origin && !checked && <Button onClick={() => start({ action: "check", address: origin })}>Check address</Button>}
    {setup && checked && (
      <>
        <p className="text-(length:--fs-sm) text-(--fg2)">Enable access to make the sign-in page and MCP endpoint at {publicHost(checked.origin)} reachable from the internet. Gateway data and MCP operations still require sign-in.</p>
        <Button variant="primary" onClick={() => start({ action: "enable", address: checked.origin })}>Enable access</Button>
      </>
    )}
    {checking && <Working label="Checking HTTPS" since={change.submittedAt} />}
    {!!results?.length && (
      <ul className="grid gap-(--s2) text-(length:--fs-sm)" aria-label="Public access checks">
        {checks.map(([id, title]) => {
          const result = results.find((item) => item.check === id)
          if (!result) return null
          return (
            <li key={id} className="flex items-center gap-(--s3)">
              {result.ok ? (
                <Check aria-label="Passed" className="size-(--fs) text-(--ok-word)" />
              ) : (
                <X aria-label="Failed" className="size-(--fs) text-(--danger-word)" />
              )}
              <span>{title}</span>
              <span className="text-(--fg3)">{result.detail}</span>
            </li>
          )
        })}
      </ul>
    )}
    {setup && !checking && !results && !checked && (
      <p className="m-0 max-w-[60ch] text-(length:--fs-xs) text-(--fg2)">
        {access.candidate
          ? "Check the detected address before opening the sign-in page and MCP endpoint to the internet."
          : access.catch_all
            ? "Your proxy forwards any host name, so the address isn't suggested. Type your own; it is checked before anything opens."
            : "Put an HTTPS proxy or Tailscale Funnel in front of this gateway and open its address once; it appears here."}
      </p>
    )}
    {failure && <div className="flex flex-wrap items-center gap-(--s3)">
      <FieldError>{failure} {trace && <code>{trace}</code>}</FieldError>
      <Button size="sm" onClick={() => change.input && start(change.input)}>Retry</Button>
    </div>}
  </div> : access.enabled && access.origin ? <McpAddress address={`${access.origin}/mcp`} /> : undefined
  return (
    <Row lead label="Public access" note={<span role="status" className="break-all">{note}</span>} detail={detail}>
      {/* Turning on needs a checked address first, so Off → On opens the setup instead of switching. */}
      <OnOff label="Public access" on={access.enabled} busy={change.isPending && change.input?.action === "disable"}
        onChange={unavailable ? undefined : () => access.enabled ? start({ action: "disable" }) : setOpen(!open)} />
    </Row>
  )
}

function McpAddress({ address }: { address: string }) {
  const [copied, copy] = useCopied()
  return (
    <FormRow label="MCP address" description={<code className="font-(family-name:--mono) break-all text-(--fg)">{address}</code>}>
      <Word onClick={() => copy(address, "Couldn't copy. Select the address and copy it manually.")}>{copied ? "Copied" : "Copy"}</Word>
    </FormRow>
  )
}
