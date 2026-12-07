import type { ReactNode } from "react"
import { lazy, Suspense, useEffect, useState } from "react"
import { useNavigate, useParams, useRouter } from "@tanstack/react-router"
import { Announcement } from "@/components/kit/feedback"
import { useDiscovering } from "@/features/machines/queries"
import { sessionsQuery, useListedSessions } from "@/features/sessions/queries"
import { nextNeedsYou } from "@/features/sessions/session-status"
import { AppWindow } from "@/components/kit/window"
import { api } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { hud } from "@/lib/hud"
import { use as trackUse } from "@/lib/telemetry"
import { queueLastChatTerminal, requestTerminal, terminalShortcut } from "@/features/terminal/shortcuts"
import { useAttention } from "./attention"
import { routePosition, useRoutePosition, views } from "./views"
import { ToolbarProvider } from "./toolbar-slot"

export function AppShell({ children }: { children: ReactNode }) {
  useShellShortcuts()
  useAttention()
  useDetailHeadingFocus()
  useViewEnter()
  const discovering = useDiscovering()
  // The palette's starting query while open; null while closed.
  const [palette, setPalette] = useState<string | null>(null)
  return (
    <ToolbarProvider>
      <AppWindow>
        {/* Move focus without changing the route's URL. */}
        <a
          href="#main"
          onClick={(event) => {
            event.preventDefault()
            document.getElementById("main")?.focus()
          }}
          className="fixed top-(--s2) left-(--s2) z-50 -translate-y-24 bg-(--text) px-(--s4) py-(--s3) font-semibold text-(--bg) focus:translate-y-0"
        >
          Skip to content
        </a>
        <main id="main" tabIndex={-1} className="grid min-h-0 min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)] outline-none">{children}</main>
        {discovering && <span className="sr-only"><Announcement>Discovering machines…</Announcement></span>}
        <ShellCommands palette={palette} setPalette={setPalette} />
      </AppWindow>
    </ToolbarProvider>
  )
}

// Switching views (Sessions, System, …) fades the new pane in with a hint of lift; within a view nothing moves.
function useViewEnter() {
  const router = useRouter()
  useEffect(() => router.subscribe("onRendered", ({ fromLocation, toLocation }) => {
    if (!fromLocation || routePosition(fromLocation.pathname).view === routePosition(toLocation.pathname).view) return
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return
    const token = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim()
    const duration = token("--dur-2")
    document.getElementById("main")?.animate(
      [{ opacity: 0, translate: `0 ${token("--enter-shift")}` }, { opacity: 1, translate: "0 0" }],
      { duration: parseFloat(duration) * (duration.endsWith("ms") ? 1 : 1000), easing: token("--ease") },
    )
  }), [router])
}

function useDetailHeadingFocus() {
  const router = useRouter()
  useEffect(() => router.subscribe("onRendered", ({ pathChanged, fromLocation, toLocation }) => {
    const { view, detail } = routePosition(toLocation.pathname)
    if (!fromLocation || !pathChanged || !detail) return
    if (view === "sessions") {
      const sessionId = toLocation.pathname.split("/")[3]
      const session = router.options.context.queryClient.getQueryData(sessionsQuery(false).queryKey)?.find((item) => encodeURIComponent(item.id) === sessionId)
      // Terminal entry owns focus. Arrowing through the source list leaves its roving focus in place.
      if (session?.transport !== "acp" || document.activeElement?.closest("[data-row-key]")) return
    }
    requestAnimationFrame(() => {
      if (router.state.location.href !== toLocation.href || document.querySelector("[aria-modal=true]")) return
      const focused = document.activeElement
      if (focused?.closest(".xterm, textarea, input, [contenteditable=true]")) return
      const headings = document.querySelectorAll<HTMLElement>("main h1")
      Array.from(headings).find((heading) => heading.getClientRects().length > 0)?.focus({ preventScroll: true })
    })
  }), [router])
}

// ⌘1–2 fire even from inputs and the terminal.
function useShellShortcuts() {
  const navigate = useNavigate()
  useEffect(() => {
    // G then 1–2, outside text fields: plain keys, which no browser, OS or password manager takes.
    let goAt = -Infinity
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.metaKey && !event.ctrlKey && !event.altKey) {
        if (event.repeat || (event.target as Element | null)?.closest?.("input, textarea, select, [contenteditable='true'], .xterm")) return
        const view = event.timeStamp - goAt < 1500 ? views[Number(/^(?:Digit|Numpad)([1-9])$/.exec(event.code)?.[1]) - 1] : undefined
        goAt = event.code === "KeyG" && !event.shiftKey ? event.timeStamp : -Infinity
        if (!view) return
        event.preventDefault()
        trackUse(`key.go-${view.id}`)
        void navigate({ to: view.to })
        return
      }
      if (!(event.metaKey || event.ctrlKey) || event.shiftKey || event.repeat) return
      // ⌥⌘ as well: Safari keeps ⌘1–9 and macOS ⌃1–9 (Desktops). Ctrl+Alt off Mac is AltGr.
      if (event.altKey && !event.metaKey) return
      if (!event.metaKey && (event.target as Element | null)?.closest?.(".xterm")) return
      // The physical key, so layouts whose digit row types punctuation still switch views.
      const digit = /^(?:Digit|Numpad)([1-9])$/.exec(event.code)?.[1]
      const view = digit ? views[Number(digit) - 1] : undefined
      if (!view) return
      event.preventDefault()
      event.stopPropagation()
      trackUse(`key.view-${view.id}`)
      void navigate({ to: view.to })
    }
    window.addEventListener("keydown", onKeyDown, true)
    return () => window.removeEventListener("keydown", onKeyDown, true)
  }, [navigate])
}

// Loaded on first open, so the palette stays out of the initial bundle.
const CommandPalette = lazy(() => import("./command-palette"))
const isMac = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform)

// ⌘K opens the palette; elsewhere Ctrl+K, or Ctrl+Shift+K in a terminal, where Ctrl+K is the shell's kill-line.
// ? outside a text field lists shortcuts. ⌘⇧J opens the next session that needs you.
function ShellCommands({ palette, setPalette }: { palette: string | null; setPalette: (update: string | null | ((current: string | null) => string | null)) => void }) {
  const navigate = useNavigate()
  const { sessions } = useListedSessions()
  const params = useParams({ strict: false })
  const { view } = useRoutePosition()
  const machine = view === "system" ? params.machine : undefined
  const openKey = params.machine && params.sessionId ? `${params.machine}:${params.sessionId}` : undefined
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as Element | null
      const inTerminal = Boolean(target?.closest?.(".xterm"))
      const key = event.key.toLowerCase()
      if (key === "k" && !event.altKey && (isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey && (event.shiftKey || !inTerminal))) {
        event.preventDefault()
        trackUse("key.palette")
        setPalette((current) => (current === null ? "" : null))
        return
      }
      const command = terminalShortcut(event, isMac)
      if (command) {
        if (command === "next") {
          if (!event.repeat) {
            trackUse("key.next-needs-you")
            const next = nextNeedsYou(sessions, openKey)
            if (next) void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: next.machine, sessionId: next.id } })
          }
        } else if (!requestTerminal(command, event.repeat)) {
          if (event.repeat) return
          trackUse(command === "new" ? "key.terminal-new" : "key.terminal")
          if (machine) {
            void api<SessionInfo>("/api/sessions", { machine, body: { transport: "shell", place: "home" } }).then(
              (shell) => navigate({ to: "/sessions/$machine/$sessionId", params: { machine, sessionId: shell.id } }),
              (error: Error) => hud.error(`Couldn't open the machine's shell. ${error.message}`),
            )
          } else {
            const chat = queueLastChatTerminal(command)
            if (!chat) return
            void navigate({ to: "/sessions/$machine/$sessionId", params: chat })
          }
        }
        event.preventDefault()
        event.stopPropagation()
        return
      }
      if (event.key === "?" && !event.metaKey && !event.ctrlKey && !event.altKey && !inTerminal && !target?.closest?.("input, textarea, select, [contenteditable='true']")) {
        event.preventDefault()
        setPalette("?")
      }
    }
    window.addEventListener("keydown", onKeyDown, true)
    return () => window.removeEventListener("keydown", onKeyDown, true)
  }, [navigate, sessions, openKey, machine, setPalette])
  return (
    <>
    {palette !== null && <Suspense fallback={null}>
      <CommandPalette initialQuery={palette} sessions={sessions} openKey={openKey} onClose={() => setPalette(null)} />
    </Suspense>}
    </>
  )
}

