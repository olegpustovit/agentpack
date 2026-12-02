import { useMachineQueries, useMachines } from "@/features/machines/queries"
import { projectsQuery } from "@/features/sessions/queries"
import { buildLibrary, type LibraryInput, type LibraryItem } from "./package-model"
import { agentpacksQuery, packagesQuery } from "./package-queries"

// Mesh-wide packages, MCP servers and agentpacks: the project page search uses skills/plugins/MCP;
// pending draft titles still need agentpack names.
export function useLibrary(): { inputs: LibraryInput[]; items: LibraryItem[]; loading: boolean; failures: string[] } {
  const machines = useMachines()
  const packages = useMachineQueries(packagesQuery)
  const agentpacks = useMachineQueries(agentpacksQuery)
  const projects = useMachineQueries(projectsQuery)
  const queries = [packages, agentpacks, projects]
  const inputs: LibraryInput[] = machines.map((machine) => ({
    machine,
    packages: packages.byMachine[machine.id]?.data ?? [],
    agentpacks: agentpacks.byMachine[machine.id]?.data ?? [],
    projects: projects.byMachine[machine.id]?.data ?? [],
  }))
  const failures = machines.flatMap((machine) => {
    // An older peer answers the Library API with a raw 404; say it needs an update.
    if (queries.some((query) => query.byMachine[machine.id]?.needsUpdate)) return [`${machine.name} needs an update to show packages pinned elsewhere.`]
    const error = queries.map((query) => query.errors[machine.id]).find(Boolean)
    return error ? [`Couldn't load packages from ${machine.name}: ${error.message}`] : []
  })
  return { inputs, items: buildLibrary(inputs), loading: queries.some((query) => query.firstLoadPending), failures }
}
