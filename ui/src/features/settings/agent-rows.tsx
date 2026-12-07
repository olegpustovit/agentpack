import { lazy, Suspense, useEffect, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useRouterState } from "@tanstack/react-router"
import { machineInfoQuery } from "@/features/machines/queries"
import { OnOff, Row, Word, Words } from "@/features/system/row"
import { api, errorText, LOCAL, routeMissing } from "@/lib/api"
import { hud } from "@/lib/hud"
import { agentDefaultsQuery, settingsQuery, type AgentDefaults } from "./queries"

const OmpPane = lazy(() => import("./omp-pane").then((module) => ({ default: module.OmpPane })))

// How much freedom new chats get. A setting that depends on another appears only when it applies.
export function AgentDefaultsRows() {
  const defaults = useQuery(agentDefaultsQuery)
  const settings = useQuery(settingsQuery).data
  const queryClient = useQueryClient()
  const save = useMutation({
    mutationFn: (change: Partial<AgentDefaults>) => api<AgentDefaults>("/api/agents/defaults", { method: "PUT", body: change }),
    onSuccess: async (next) => {
      await queryClient.cancelQueries({ queryKey: agentDefaultsQuery.queryKey })
      queryClient.setQueryData(agentDefaultsQuery.queryKey, next)
      await queryClient.invalidateQueries({ queryKey: agentDefaultsQuery.queryKey })
    },
    onError: (error, change) => hud.error(`Couldn't change agent defaults: ${errorText(error)}`, () => save.mutate(change)),
  })
  if (defaults.error) {
    if (routeMissing(defaults.error)) return <Row label="Update this gateway to change these." />
    return <Row label={`Couldn't load: ${defaults.error.message}`}><Word onClick={() => void defaults.refetch()}>Retry</Word></Row>
  }
  if (!defaults.data) return null
  const { agentpack_tools: tools, replace_subagents: replace, bypass_permissions: bypass, auto_approve_helpers: helpers, code_mode: code, remote_commands: remote } = defaults.data
  const mine = settings?.can_manage !== false
  const toggle = (label: string, key: keyof AgentDefaults, on: boolean, note?: string, indent?: boolean) => (
    <Row label={label} note={note} indent={indent}>
      <OnOff label={label} on={on} busy={save.isPending} onChange={mine ? (next) => save.mutate({ [key]: next }) : undefined} />
    </Row>
  )
  return (
    <>
      {bypass !== undefined && (
        <Row label="Permissions" note={bypass ? "Run commands and edit files without asking." : undefined}>
          {mine
            ? <Words label="Permissions" value={bypass ? "never" : "ask"} items={[["ask", "Ask first"], ["never", "Never ask"]]} onChange={(next) => save.mutate({ bypass_permissions: next === "never" })} />
            : <span className="text-(--text2)">{bypass ? "Never ask" : "Ask first"}</span>}
        </Row>
      )}
      {bypass === false && helpers !== undefined && toggle("Helper chats skip asking", "auto_approve_helpers", helpers, undefined, true)}
      {toggle("agentpack tools", "agentpack_tools", tools, "Helpers, other chats, questions, packages.")}
      {tools && toggle("Replace built-in subagents", "replace_subagents", replace, undefined, true)}
      {tools && code !== undefined && toggle("Code mode", "code_mode", code, "Chats act only through scripts.", true)}
      {tools && code && toggle("Commands on other machines", "remote_commands", remote ?? false, undefined, true)}
      <Omp />
    </>
  )
}

function Omp() {
  const installed = useQuery(machineInfoQuery(LOCAL)).data?.agents.some((agent) => agent.harness === "omp" && agent.installed)
  const linked = useRouterState({ select: (state) => state.location.hash === "omp" })
  const [open, setOpen] = useState(false)
  useEffect(() => { if (linked) setOpen(true) }, [linked])
  if (!installed && !linked) return null
  return (
    <div id="omp">
      <Row label="Oh My Pi" detail={open && <Suspense fallback={null}><OmpPane /></Suspense>}>
        <Word aria-expanded={open} onClick={() => setOpen(!open)}>{open ? "Hide" : "Models"}</Word>
      </Row>
    </div>
  )
}
