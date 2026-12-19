import { useQuery } from "@tanstack/react-query"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { sessionsQuery } from "@/features/sessions/queries"
import type { McpCall } from "./mcp-call"
import { machineNameMap, mcpLabel, sessionNameMap } from "./tool-title"

function McpTitleText({ verb, detail }: { verb: string; detail: string }) {
  return (
    <span className="flex min-w-0 flex-1 items-baseline gap-(--s2)">
      <span className="shrink-0 text-(--fg)">{verb}</span>
      {detail && <span className="min-w-0 truncate text-(--fg2)"><span className="sr-only"> </span>{detail}</span>}
    </span>
  )
}

function AgentpackMcpTitle({ call, input, pending }: { call: McpCall; input: unknown; pending?: boolean }) {
  const live = useEventsConnected()
  const { data: sessions } = useQuery(sessionsQuery(live))
  const machines = useMachines()
  const localNode = useQuery(identityQuery).data?.node
  const sessionNames = sessionNameMap(sessions)
  const machineNames = machineNameMap(machines, localNode)
  const sessionName = (id: string) => sessionNames.get(id) ?? sessionNames.get(id.replace(/^session-/, "")) ?? id.replace(/^session-/, "").slice(0, 8)
  const machineName = (id: string) => machineNames.get(id) ?? id
  const [verb, detail] = mcpLabel(call, input, sessionName, machineName, pending)
  return <McpTitleText verb={verb} detail={detail} />
}

export function McpTitle({ call, input, pending }: { call: McpCall; input?: unknown; pending?: boolean }) {
  const args = input ?? call.args
  if (call.server === "agentpack") return <AgentpackMcpTitle call={call} input={args} pending={pending} />
  const [verb, detail] = mcpLabel(call, args, String, String)
  return <McpTitleText verb={verb} detail={detail} />
}
