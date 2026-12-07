// The left column is fixed at 360 px and cannot collapse.
// shortcut: stub for session-list's reveal-on-focus; delete once that call is gone.
export function useSidebar(): { panelRef: { current: { isCollapsed: () => boolean; expand: () => void } | null } } {
  return { panelRef: { current: null } }
}
