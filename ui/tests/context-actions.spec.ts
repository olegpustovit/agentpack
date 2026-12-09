import { expect, test } from "@playwright/test"
import { mockAPI, newChatPicker, projectRow } from "./helpers"

test.beforeEach(async ({ page }) => {
  await mockAPI(page, { fleet: true })
})

test('New opens the same actions by right click and keyboard and preselects the project', async ({ page }) => {
  await page.goto('/sessions')
  const menu = page.getByRole('menu', { name: 'Context actions' })
  const trigger = page.locator('[data-ui="sidebar.new-session"]')
  await expect(page.getByRole('button', { name: 'alpha', exact: true })).toBeVisible()
  await trigger.click({ button: 'right' })
  await expect(menu.getByRole('menuitem', { name: 'New terminal' })).toBeVisible()
  await expect(menu.getByRole('menuitem', { name: 'New in worktree' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(menu).toHaveCount(0)
  await expect(trigger).toBeFocused()
  await trigger.press('Shift+F10')
  await expect(menu.getByRole('menuitem', { name: 'New chat', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await trigger.press('ContextMenu')
  await menu.getByRole('menuitem', { name: 'New chat in beta', exact: true }).click()
  await expect(newChatPicker(page, 'Project')).toHaveAccessibleName('Project: beta')
  await expect(page.getByRole('textbox', { name: 'First message' })).toBeFocused()
})

test('New in worktree selects a fresh worktree in the existing form', async ({ page }) => {
  await page.route('**/api/projects', (route) => route.fulfill({ json: [projectRow('/work/alpha', [{ harness: 'codex' }], {
    checkouts: [{ directory: '/work/alpha', kind: 'main', branch: 'main' }],
  })] }))
  await Promise.all([
    page.waitForResponse((response) => new URL(response.url()).pathname === '/api/projects' && !new URL(response.url()).search),
    page.goto('/sessions'),
  ])
  await page.locator('[data-ui="sidebar.new-session"]').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'New in worktree' }).click()
  await expect(newChatPicker(page, 'Branch')).toHaveAccessibleName('Branch: new worktree')
})

test.describe('touch', () => {
  test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })

  test('holding a project heading opens its actions without folding the project', async ({ page }) => {
    await page.goto('/sessions')
    const project = page.getByRole('button', { name: 'alpha', exact: true })
    await expect(project).toBeVisible()
    await page.clock.install()
    const box = (await project.boundingBox())!
    const cdp = await page.context().newCDPSession(page)
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + 30, y: box.y + box.height / 2 }] })
    await page.clock.runFor(550)
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(page.getByRole('menuitem', { name: 'New chat in alpha' })).toBeVisible()
    await expect(project).toHaveAttribute('aria-expanded', 'true')
    await expect(project).toHaveAttribute('data-context-open', '')
    await expect(page.getByRole('menuitem', { name: 'New chat in alpha' })).not.toBeFocused()
  })
})

test('project settings open from the sidebar and packages declare their commands', async ({ page }) => {
  await page.route('**/api/projects', (route) => route.fulfill({ json: [projectRow('/work/alpha', [], {
    packages: [{ module: 'github.com/acme/docs', name: 'Docs', kind: 'skill', commit: 'abcd1234', direct: true }],
  })] }))
  await page.goto('/sessions')
  const menu = page.getByRole('menu', { name: 'Context actions' })
  await page.getByRole('button', { name: 'alpha', exact: true }).click({ button: 'right' })
  await menu.getByRole('menuitem', { name: 'Project settings…' }).click()
  await expect(page).toHaveURL(/sessions\/project\//)
  const pkg = page.getByRole('region', { name: 'Packages' }).getByText('Docs', { exact: true })
  await pkg.click({ button: 'right' })
  await expect(menu.getByRole('menuitem')).toHaveText(['Copy row', 'Remove'])
})

test('the last visible sidebar row owns its menu above the footer', async ({ page }) => {
  await page.goto('/sessions')
  const chats = page.getByRole('navigation', { name: 'Chats' })
  const row = chats.locator('[data-row-key]').last()
  const footer = page.getByRole('navigation', { name: 'Views' })
  await row.scrollIntoViewIfNeeded()
  const [listBox, footerBox] = await Promise.all([chats.boundingBox(), footer.boundingBox()])
  expect(listBox!.y + listBox!.height).toBeLessThanOrEqual(footerBox!.y)
  await row.click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Copy session ID' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Crew', exact: true })).toHaveCount(0)
})
