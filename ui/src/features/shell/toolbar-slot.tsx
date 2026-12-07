import { createContext, type KeyboardEvent, type ReactNode, useContext, useState } from "react"
import { createPortal } from "react-dom"

type SlotElement = HTMLElement | null
type SlotTarget = { element: SlotElement; setElement: (element: SlotElement) => void; title: SlotElement; setTitle: (element: SlotElement) => void }

const ToolbarSlotContext = createContext<SlotTarget | null>(null)

export function ToolbarProvider({ children }: { children: ReactNode }) {
  const [element, setElement] = useState<SlotElement>(null)
  const [title, setTitle] = useState<SlotElement>(null)
  return <ToolbarSlotContext value={{ element, setElement, title, setTitle }}>{children}</ToolbarSlotContext>
}

// There is no toolbar. A route that still portals a title or actions gets one unruled line above
// its work; it takes no space when empty. Prefer drawing the header in your own page.
export function PageHead() {
  const target = useContext(ToolbarSlotContext)
  return (
    <div data-slot="page-head" className="flex shrink-0 flex-wrap items-end gap-x-(--s4) px-(--margin) has-[>:not(:empty)]:pt-(--s5) has-[>:not(:empty)]:pb-(--s3)">
      <div ref={target?.setTitle} className="min-w-0 flex-1 empty:hidden" />
      <div ref={target?.setElement} className="ms-auto flex shrink-0 items-center gap-(--s3) empty:hidden" />
    </div>
  )
}

export function ToolbarSlot({ children }: { children: ReactNode }) {
  const target = useContext(ToolbarSlotContext)
  return target?.element ? createPortal(children, target.element) : null
}

// The page's one h1. `onRename` puts a button inside it: the heading keeps the title as its name.
export function ToolbarTitle({ title, subtitle, onRename, editing }: {
  title: string
  subtitle?: string
  onRename?: () => void
  editing?: ReactNode
}) {
  const target = useContext(ToolbarSlotContext)
  if (!target?.title) return null
  // Enter and Space come with the button; F2 matches rename in the list.
  function onKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.key !== "F2" || !onRename) return
    event.preventDefault()
    onRename()
  }
  return createPortal(
    <div className="flex min-w-0 flex-col">
      {editing ?? (
        <h1 tabIndex={-1} className="truncate text-(length:--t-head) leading-tight font-semibold tracking-[-.02em]">
          {onRename ? (
            <button type="button" title="Rename" onClick={onRename} onKeyDown={onKeyDown} className="max-w-full cursor-text truncate text-start">
              {title}
            </button>
          ) : title}
        </h1>
      )}
      {subtitle && !editing && <span className="truncate text-(length:--t-meta) text-(--text2)">{subtitle}</span>}
    </div>,
    target.title,
  )
}
