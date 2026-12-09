import { lazy, Suspense, useEffect, useRef, useState, type MouseEvent, type PointerEvent, type ReactNode } from "react"
import { contentActions, nativeContext, scopedActions, declaredControls, type ContextAction } from "./context-actions"

const ContextPopup = lazy(() => import("./context-popup"))
const holdDelay = 500

export type ContextRequest = { x: number; y: number; items: ContextAction[]; focus: HTMLElement | null; touch: boolean; source: HTMLElement | null }

export function ContextSurface({ children, background }: { children: ReactNode; background: (target: Element) => ContextAction[] }) {
  const [request, setRequest] = useState<ContextRequest | null>(null)
  const press = useRef<{ id: number; timer: number; x: number; y: number } | null>(null)
  const held = useRef(false)

  function cancelPress() {
    window.clearTimeout(press.current?.timer)
    press.current = null
  }
  useEffect(() => cancelPress, [])
  const source = request?.source
  useEffect(() => {
    if (!source) return
    source.setAttribute('data-context-open', '')
    return () => source.removeAttribute('data-context-open')
  }, [source])

  function open(event: MouseEvent<HTMLElement>) {
    const target = event.target
    if (!(target instanceof Element) || !event.currentTarget.contains(target) || event.defaultPrevented || target.closest('[role="menu"],[role="listbox"],[data-slot="permission-card"],[data-slot="elicitation-card"]') || nativeContext(target)) return
    if (held.current && event.nativeEvent.isTrusted) {
      event.preventDefault()
      return
    }
    const content = contentActions(target)
    const scoped = scopedActions(event)
    const items = content.length ? content : scoped?.items ?? declaredControls(target)
    const actions = scoped || items.length ? items : target.matches('[data-context-background]') ? background(target) : []
    const available = actions.filter((item) => !item.disabled)
    if (!available.length || (available.length === 1 && available[0]?.label === target.closest('[data-context-label]')?.getAttribute('data-context-label'))) return
    event.preventDefault()
    const focused = target.ownerDocument.activeElement
    const focus = target.closest<HTMLElement>('a,button,summary,textarea,[tabindex]:not(main)') ?? (focused instanceof HTMLElement ? focused : null)
    const touch = event.nativeEvent instanceof globalThis.PointerEvent && event.nativeEvent.pointerType === 'touch'
    // The row a menu is about takes the press wash, as Build rows do; a touch hold also marks a lone control.
    const row = scoped?.source ?? target.closest<HTMLElement>('[data-context-copy]')
    setRequest({ x: event.clientX, y: event.clientY, items: actions, focus, touch, source: row ?? (touch ? focus : null) })
  }

  function startPress(event: PointerEvent<HTMLElement>) {
    cancelPress()
    held.current = false
    const target = event.target
    if (!event.isPrimary || event.pointerType !== 'touch' || !(target instanceof Element) || nativeContext(target) || target.closest('[role="menu"],[role="listbox"],[data-slot="permission-card"],[data-slot="elicitation-card"]')) return
    const { pointerId: id, clientX: x, clientY: y } = event
    press.current = { id, x, y, timer: window.setTimeout(() => {
      if (!target.isConnected) return
      held.current = !target.dispatchEvent(new globalThis.PointerEvent('contextmenu', { bubbles: true, cancelable: true, pointerType: 'touch', clientX: x, clientY: y }))
    }, holdDelay) }
  }

  return (
    <>
      <main id="main" tabIndex={-1} className="grid min-h-0 min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)] outline-none"
        onContextMenu={open}
        onKeyDownCapture={(event) => {
          if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return
          if (!(event.target instanceof Element) || nativeContext(event.target)) return
          const box = event.target.getBoundingClientRect()
          if (!event.target.dispatchEvent(new globalThis.MouseEvent('contextmenu', {
            bubbles: true, cancelable: true, clientX: box.left + box.width / 2, clientY: box.bottom,
          }))) {
            event.preventDefault()
            event.stopPropagation()
          }
        }}
        onPointerDownCapture={startPress}
        onPointerMoveCapture={(event) => {
          const pending = press.current
          if (pending?.id === event.pointerId && Math.hypot(event.clientX - pending.x, event.clientY - pending.y) > 10) cancelPress()
        }}
        onPointerUpCapture={cancelPress} onPointerCancelCapture={cancelPress} onScrollCapture={cancelPress}
        onClickCapture={(event) => {
          if (!held.current || event.detail === 0) return
          held.current = false
          event.preventDefault()
          event.stopPropagation()
        }}
      >{children}</main>
      {request && <Suspense fallback={null}><ContextPopup request={request} onClose={() => setRequest(null)} /></Suspense>}
    </>
  )
}
