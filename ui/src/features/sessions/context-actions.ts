import { copyAction, type ContextAction } from "@/components/kit/context-actions"
import type { ListedSession } from "./group"
import { canStart, sessionRules, type MergedProject } from "./rules"

export type LaunchKind = 'chat' | 'terminal' | 'worktree'
type Place = { machine: string; folder: string }
type Open = (kind: LaunchKind, place?: Place) => void

export function newSessionActions(projects: MergedProject[], open: Open): ContextAction[] {
  const recent = projects.flatMap((project) => {
    const place = project.places.find(canStart)
    return place && project.lastUsed ? [{ project, place }] : []
  })
  const worktree = recent.flatMap(({ project }) => project.places).find((place) =>
    canStart(place) && place.checkout?.kind !== 'worktree' && (place.checkout?.branch || place.row.git?.head))
  return [
    { label: 'New chat', run: () => open('chat') },
    { label: 'New terminal', run: () => open('terminal') },
    { label: 'New in worktree', run: () => open('worktree', worktree && { machine: worktree.machine, folder: worktree.row.directory }) },
    ...recent.slice(0, 7).map(({ project, place }) => {
      const name = recent.some((other) => other.project !== project && other.project.name === project.name)
        ? [project.name, place.machineName, place.row.directory].join(' · ') : project.name
      return { label: 'New chat in ' + name, group: 1, run: () => open('chat', { machine: place.machine, folder: place.row.directory }) }
    }),
  ]
}

export type RowActions = {
  rename: () => void
  restart: () => void
  stop: () => void
  move: () => void
  close: () => void
  installPackage: () => void
  reconnect: () => void
  closeTerminal: () => void
  projectSettings: () => void
  tools: () => void
}

const closeShortcut = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform) ? "⌘⌫" : "Ctrl+Del"

export function sessionMenuActions(session: ListedSession, selected: boolean, actions: RowActions): ContextAction[] {
  const rules = sessionRules(session)
  return [
    { label: "Rename…", shortcut: "F2", disabled: !rules.rename, run: actions.rename },
    copyAction("Copy session ID", session.id),
    { label: "Restart…", group: 1, disabled: !rules.restart || (session.transport === "acp" && !session.state.running), run: actions.restart },
    { label: "Move to…", group: 1, disabled: !rules.move, run: actions.move, ui: "row.move" },
    { label: "Install package…", group: 1, disabled: !rules.projectSettings, run: actions.installPackage },
    { label: "Project settings…", group: 1, disabled: !rules.projectSettings, run: actions.projectSettings },
    ...(session.transport === "acp" ? [
      { label: "agentpack tools", group: 1, checked: Boolean(session.tools), disabled: session.offline || Boolean(session.archived_at), run: actions.tools },
    ] : [
      { label: "Reconnect", group: 1, disabled: !rules.reconnect, run: actions.reconnect },
      { label: "Close terminal", group: 1, disabled: !selected, run: actions.closeTerminal },
    ]),
    { label: "Stop agent…", group: 2, danger: true, disabled: !rules.stop, run: actions.stop },
    { label: "Close", group: 2, shortcut: closeShortcut, disabled: !rules.close, run: actions.close },
  ]
}
