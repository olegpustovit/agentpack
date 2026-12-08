import { useRef } from "react"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { actionGroups } from "./context-actions"
import type { ContextRequest } from "./context-surface"
import { Menu, MenuContent, MenuItem } from "./overlays"

export default function ContextPopup({ request, onClose }: { request: ContextRequest; onClose: () => void }) {
  const root = useRef<HTMLDivElement>(null)
  return (
    <Menu open modal={false} onOpenChange={(open, details) => {
      if (open) return
      onClose()
      if (details.reason === 'escape-key' && request.focus?.isConnected) request.focus.focus({ preventScroll: true })
    }} onOpenChangeComplete={(open) => {
      if (open && !request.touch) root.current?.querySelector<HTMLElement>('[role^="menuitem"]')?.focus({ preventScroll: true })
    }}>
      <MenuContent ref={root} aria-label="Context actions" side="right" align="start" finalFocus={false}
        anchor={{ getBoundingClientRect: () => DOMRect.fromRect({ x: request.x, y: request.y }) }}
        className="select-none motion-reduce:animate-none">
        {actionGroups(request.items).map((group, index) => (
          <div key={group[0]!.label} role="presentation">
            {index > 0 && <DropdownMenuSeparator />}
            {group.map((item) => <MenuItem key={item.label} label={item.label} danger={item.danger} shortcut={item.shortcut} data-ui={item.ui}
              {...(item.checked === undefined ? {} : { role: 'menuitemcheckbox', 'aria-checked': item.checked, shortcut: item.checked ? 'On' : 'Off' })}
              onClick={() => {
                onClose()
                if (request.focus?.isConnected) request.focus.focus({ preventScroll: true })
                item.run()
              }}>{item.label}</MenuItem>)}
          </div>
        ))}
      </MenuContent>
    </Menu>
  )
}
