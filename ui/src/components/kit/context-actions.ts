import type { MouseEvent } from "react"
import { copyText, hud } from "@/lib/hud"

export type ContextAction = {
  label: string
  run: () => void
  shortcut?: string
  danger?: boolean
  disabled?: boolean
  checked?: boolean
  ui?: string
  group?: number
}

const actionsByEvent = new WeakMap<Event, { items: ContextAction[]; source: HTMLElement }>()

// A child region can supply actions without mounting a menu instance for every row.
export function contextActions(items: (event: MouseEvent<HTMLElement>) => ContextAction[]) {
  return {
    onContextMenu(event: MouseEvent<HTMLElement>) {
      if (!actionsByEvent.has(event.nativeEvent)) actionsByEvent.set(event.nativeEvent, { items: items(event), source: event.currentTarget })
    },
  }
}

export function scopedActions(event: MouseEvent) {
  return actionsByEvent.get(event.nativeEvent)
}

export function actionGroups(items: ContextAction[]) {
  const groups = new Map<number, ContextAction[]>()
  for (const item of items) {
    if (item.disabled) continue
    const key = item.group ?? 0
    const group = groups.get(key) ?? []
    group.push(item)
    groups.set(key, group)
  }
  return [...groups].sort(([left], [right]) => left - right).flatMap(([, group]) => Array.from({ length: Math.ceil(group.length / 7) }, (_, index) => group.slice(index * 7, index * 7 + 7)))
}

export function copyAction(label: string, value: string): ContextAction {
  return { label, run: () => { void copyText(value) } }
}

const optedIn = '[data-context-label]'

export function nativeContext(target: Element) {
  if (target.closest('.xterm')) return false
  const selected = target.ownerDocument.getSelection()
  return Boolean(target.closest('input,textarea,select,[contenteditable]:not([contenteditable="false"]),iframe,[data-context-native]') ||
    selected && !selected.isCollapsed && selected.containsNode(target, true))
}

function controlAction(control: HTMLElement): ContextAction | undefined {
  if (control.matches(':disabled,[aria-disabled="true"],[aria-hidden="true"]') || !control.getClientRects().length || getComputedStyle(control).visibility !== 'visible') return
  const label = control.dataset.contextLabel
  if (!label) return
  return {
    label,
    shortcut: control.dataset.contextShortcut,
    danger: control.hasAttribute("data-context-danger"),
    // A danger, or an action that ends something (Forget), is the last group, after Copy row.
    group: control.matches("[data-context-danger],[data-context-last]") ? 1 : 0,
    run: () => { if (control.isConnected) control.click() },
  }
}

export function contentActions(target: Element): ContextAction[] {
  const link = target.closest<HTMLAnchorElement>('.md a[href], a[data-slot="attachment-link"][href]')
  if (link) return [{ label: link.download ? 'Download' : 'Open link', run: () => link.click() }, copyAction('Copy link', link.href)]
  const image = target.closest<HTMLImageElement>('img')
  const preview = image?.closest<HTMLElement>('button[data-context-label="Preview"]')
  if (image && preview) return [controlAction(preview), copyAction('Copy image link', image.currentSrc || image.src)].filter((item) => item !== undefined)
  const code = target.closest<HTMLElement>('pre,.code-block')
  if (code && !target.closest('[data-copy-code]')) return [copyAction('Copy code', code.querySelector('code')?.textContent ?? code.innerText)]
  return []
}

export function declaredControls(target: Element): ContextAction[] {
  const row = target.closest<HTMLElement>('[data-context-row],[data-context-copy]')
  const control = target.closest<HTMLElement>(optedIn)
  const controls = row ? Array.from(row.querySelectorAll<HTMLElement>(optedIn)) : control ? [control] : []
  const items = controls.flatMap((item) => controlAction(item) ?? [])
  if (control instanceof HTMLAnchorElement && control.hasAttribute('data-context-copy-link')) items.push(copyAction('Copy link', control.href))
  const text = row?.hasAttribute('data-context-copy') ? row.innerText.trim() : ''
  if (text) items.push(copyAction('Copy row', text))
  if (items.length === 1 && controls.length === 1 && controls[0] === control && !text) return []
  return items
}

export function pasteText(field: HTMLTextAreaElement | null, update: (value: string) => void) {
  if (!field || !navigator.clipboard?.readText) return
  function paste() {
    if (!field?.isConnected || field.disabled || field.readOnly) return
    void navigator.clipboard.readText().then((text) => {
      if (!field.isConnected || field.disabled || field.readOnly || !text) return
      const start = field.selectionStart
      update(field.value.slice(0, start) + text + field.value.slice(field.selectionEnd))
      field.focus()
      requestAnimationFrame(() => field.setSelectionRange(start + text.length, start + text.length))
    }, (error) => hud.error("Couldn’t paste. Use the keyboard or the browser’s Paste command.", paste, error))
  }
  paste()
}
