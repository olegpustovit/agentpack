import { createContext, type KeyboardEvent, type ReactNode, useContext, useState } from "react"
import { createPortal } from "react-dom"
import { cn } from "@/lib/utils"

type SlotElement = HTMLElement | null
type SlotTarget = { element: SlotElement; setElement: (element: SlotElement) => void; title: SlotElement; setTitle: (element: SlotElement) => void }

const ToolbarSlotContext = createContext<SlotTarget | null>(null)

// Provided by the app shell, above the toolbar and the routed content.
export function ToolbarProvider({ children }: { children: ReactNode }) {
  const [element, setElement] = useState<SlotElement>(null)
  const [title, setTitle] = useState<SlotElement>(null)
  return <ToolbarSlotContext value={{ element, setElement, title, setTitle }}>{children}</ToolbarSlotContext>
}

// Sits before the Commands button. Empty targets take no space, so routes without a slot see no gap.
export function ToolbarTarget() {
  const target = useContext(ToolbarSlotContext)
  return <div ref={target?.setElement} className="flex shrink-0 items-center gap-(--s2) empty:hidden [&_[data-slot=button]]:rounded-full" />
}

// Routes render trailing toolbar controls here; they appear only while that route is mounted.
export function ToolbarSlot({ children }: { children: ReactNode }) {
  const target = useContext(ToolbarSlotContext)
  return target?.element ? createPortal(children, target.element) : null
}

// The empty target is a CSS peer: the shell's fallback view label shows only while no route fills it.
export function ToolbarTitleTarget() {
  const target = useContext(ToolbarSlotContext)
  return <div ref={target?.setTitle} className="peer min-w-24 flex-1 empty:hidden" />
}

// Object title and subtitle: the page's one h1. Routes render this instead of an in-pane heading, which would eat pane height.
// `onRename` makes the title editable in place (click / Enter / F2); `editing` replaces the h1 while renaming.
export function ToolbarTitle({ title, subtitle, onRename, editing }: {
  title: string
  subtitle?: string
  onRename?: () => void
  editing?: ReactNode
}) {
  const target = useContext(ToolbarSlotContext)
  if (!target?.title) return null
  function onKeyDown(event: KeyboardEvent<HTMLHeadingElement>) {
    if (!onRename) return
    if (event.key === "Enter" || event.key === "F2") {
      event.preventDefault()
      onRename()
    }
  }
  return createPortal(
    <div className="flex min-w-0 flex-col justify-center leading-tight">
      {editing ?? (
        <h1
          tabIndex={onRename ? 0 : -1}
          role={onRename ? "button" : undefined}
          aria-label={onRename ? "Rename session" : undefined}
          title={onRename ? "Rename" : undefined}
          onClick={onRename}
          onKeyDown={onKeyDown}
          className={cn("truncate text-(length:--fs-lg) font-semibold tracking-[-.01em]", onRename && "cursor-text")}
        >
          {title}
        </h1>
      )}
      {subtitle && !editing && <span className="truncate text-(length:--fs-xs) text-(--fg2)">{subtitle}</span>}
    </div>,
    target.title,
  )
}
