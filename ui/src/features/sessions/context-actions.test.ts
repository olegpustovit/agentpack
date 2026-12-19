// @vitest-environment node

import { expect, it, vi } from "vitest"
import { newSessionActions } from "./context-actions"
import { mergeProjects, stubRow } from "./rules"

it('offers one prefilled launch for every recent startable project', () => {
  const recent = (path: string) => ({ ...stubRow(path), last_used: '2026-10-25T00:00:00Z' })
  const projects = mergeProjects([{ id: 'local', name: 'Local', online: true }, { id: 'peer', name: 'Peer', online: false }], {
    local: [recent('/work/alpha'), { ...recent('/work/deleted'), available: false }, stubRow('/work/discovered')],
    peer: [recent('/work/offline')],
  })
  const open = vi.fn()
  const actions = newSessionActions(projects, open)
  expect(actions.map(({ label }) => label)).toEqual(['New chat', 'New terminal', 'New in worktree', 'New chat in alpha'])
  actions[1]?.run()
  actions.at(-1)?.run()
  expect(open).toHaveBeenNthCalledWith(1, 'terminal')
  expect(open).toHaveBeenNthCalledWith(2, 'chat', { machine: 'local', folder: '/work/alpha' })
})
