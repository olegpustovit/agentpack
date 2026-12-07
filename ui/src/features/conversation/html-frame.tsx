import { useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { Maximize, Minimize, X } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { currentTheme } from "@/features/settings/theme"

const clampHeight = (height: number) => Math.min(2000, Math.max(80, Math.ceil(height)))

export function HtmlFrame({ src, title, heightHint, children }: { src: string; title: string; heightHint: number; children: ReactNode }) {
  const frame = useRef<HTMLIFrameElement>(null)
  const surface = useRef<HTMLDivElement>(null)
  const close = useRef<HTMLButtonElement>(null)
  const [height, setHeight] = useState(clampHeight(Number.isFinite(heightHint) ? heightHint : 320))
  const [dialog, setDialog] = useState(false)

  function sendTheme() {
    const css = getComputedStyle(document.documentElement)
    const preference = currentTheme()
    const theme = preference === "system" ? (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light") : preference
    const variables = Object.fromEntries(["--background", "--foreground", "--primary"].map((name) => [name, css.getPropertyValue(name).trim()]))
    // An opaque window has no target origin. Only send theme data to this frame.
    frame.current?.contentWindow?.postMessage({ jsonrpc: "2.0", method: "ui/notifications/host-context-changed", params: { theme, styles: { variables } } }, "*")
  }

  useLayoutEffect(() => {
    function receive(event: MessageEvent) {
      const target = frame.current
      if (!target || !target.contentWindow || event.source !== target.contentWindow || event.origin !== "null") return
      const message = event.data
      if (message?.jsonrpc !== "2.0") return
      if (message.method === "ui/notifications/size-changed" && !("id" in message)) {
        const value = message.params?.height
        if (typeof value === "number" && Number.isFinite(value) && value > 0) setHeight(clampHeight(value))
      }
      if (message.method === "agentpack/close-render" && document.activeElement === target) {
        if (document.fullscreenElement === surface.current) void document.exitFullscreen().catch(() => {})
        setDialog(false)
      }
      if (message.method !== "ui/open-link" || !document.hasFocus() || document.activeElement !== target || !navigator.userActivation?.isActive) return
      const { id } = message
      if (id !== null && typeof id !== "string" && !Number.isFinite(id)) return
      if (typeof message.params?.url !== "string") return
      let url: URL
      try { url = new URL(message.params.url) } catch { return }
      if (url.protocol !== "http:" && url.protocol !== "https:") return
      window.open(url.href, "_blank", "noopener,noreferrer")
      target.contentWindow.postMessage({ jsonrpc: "2.0", id, result: {} }, "*")
    }
    window.addEventListener("message", receive)
    const observer = new MutationObserver(sendTheme)
    observer.observe(document.documentElement, { attributeFilter: ["data-theme"] })
    const scheme = matchMedia("(prefers-color-scheme: dark)")
    scheme.addEventListener("change", sendTheme)
    return () => {
      window.removeEventListener("message", receive)
      observer.disconnect()
      scheme.removeEventListener("change", sendTheme)
    }
  }, [])

  const render = <iframe ref={frame} src={src} title={title} height={height} sandbox="allow-scripts" referrerPolicy="no-referrer" onLoad={sendTheme} className="block w-full min-h-0 grow" />
  return (
    <Dialog open={dialog} onOpenChange={setDialog}>
      <div ref={surface} className="group/frame flex min-w-0 flex-col [&:fullscreen]:bg-background">
        <div className="flex shrink-0 items-center justify-between gap-(--s3) border-b-[0.5px] border-(--sep-soft) px-(--s4) py-(--s2)">
          {children}
          <DialogTrigger aria-label="Expand render" className="group-[:fullscreen]/frame:hidden" render={<Button variant="ghost" size="icon" />} onClick={(event) => {
            if (!document.fullscreenEnabled || !surface.current?.requestFullscreen) return
            event.preventBaseUIHandler()
            void surface.current.requestFullscreen().catch(() => setDialog(true))
          }}><Maximize /></DialogTrigger>
          <Button aria-label="Exit fullscreen" variant="ghost" size="icon" className="hidden group-[:fullscreen]/frame:inline-flex" onClick={() => void document.exitFullscreen()}><Minimize /></Button>
        </div>
        {dialog ? <div style={{ height }} /> : render}
      </div>
      {/* shortcut: dialog remounts the frame, preserve state when fullscreen is available */}
      {dialog && <DialogContent initialFocus={close} showCloseButton={false} className="w-[calc(100%-1rem)] sm:max-w-5xl">
        <div className="flex items-center justify-between gap-(--s3)">
          <DialogTitle className="min-w-0 truncate">{title}</DialogTitle>
          <DialogClose aria-label="Close" ref={close} render={<Button variant="ghost" size="icon" />}><X /></DialogClose>
        </div>
        <div className="max-h-[80dvh] overflow-auto">{render}</div>
      </DialogContent>}
    </Dialog>
  )
}
