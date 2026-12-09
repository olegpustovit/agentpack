import { expect, it, vi } from "vitest"
import { actionGroups, contentActions, declaredControls, nativeContext } from "./context-actions"

it('places applicable actions first and separates destructive items', () => {
  const run = () => {}
  const groups = actionGroups([
    { label: 'Open', run },
    { label: 'Unavailable', disabled: true, run },
    ...Array.from({ length: 8 }, (_, index) => ({ label: 'Project ' + index, group: 1, run })),
    { label: 'Remove', group: 2, danger: true, run },
  ])
  expect(groups.map((group) => group.length)).toEqual([1, 7, 1, 1])
  expect(groups.map((group) => group[0]?.label)).toEqual(['Open', 'Project 0', 'Project 7', 'Remove'])
})

it('preserves native editing and supplies link and code commands', () => {
  const fragment = document.createElement('div')
  fragment.innerHTML = '<div class="md"><a href="https://example.test/">Link</a><pre><code>literal</code></pre></div><textarea></textarea>'
  expect(nativeContext(fragment.querySelector('textarea')!)).toBe(true)
  expect(contentActions(fragment.querySelector('a')!).map(({ label }) => label)).toEqual(['Open link', 'Copy link'])
  expect(contentActions(fragment.querySelector('code')!).map(({ label }) => label)).toEqual(['Copy code'])
})

it('ignores accessibility names and standalone click echoes', () => {
  const row = document.createElement('div')
  row.dataset.contextRow = ''
  row.innerHTML = '<button aria-label="Allow once">Allow</button><button data-context-label="Open">Show</button>'
  const [approval, open] = row.querySelectorAll('button')
  vi.spyOn(open!, 'getClientRects').mockReturnValue([{ width: 10 }] as unknown as DOMRectList)
  expect(declaredControls(open!)).toEqual([])
  expect(declaredControls(approval!).map(({ label }) => label)).toEqual(['Open'])
  expect(declaredControls(approval!).some(({ label }) => label === 'Allow once')).toBe(false)
})
