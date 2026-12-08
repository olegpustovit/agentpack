import { Terminal, type ITheme } from "@xterm/xterm"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { WebLinksAddon } from "@xterm/addon-web-links"
import { api, LOCAL, traceOf } from "@/lib/api"
import type { SessionInfo, TerminalState } from "@/lib/api-types"
import { recordAPI, traceRequest } from "@/lib/telemetry"
import { BASE_FONT, fitFont, MIN_FONT, nudgeFont } from "./fit"
import { screenReaderEnabled } from "./screen-reader"

declare global {
  interface Window {
    // Only set under WebDriver (Playwright) so tests can read selection, modes and writes.
    __agentpackTerminal?: Terminal
  }
}

export type TerminalSnapshot = {
  busy: boolean
  loading: boolean
  error?: string
  banner: string
  fontSize: number
  fit: boolean
  mouseOwned: boolean
  shellCommand?: TerminalState["shell_command"]
  ended: boolean
  connected: boolean
  canType: boolean
  rows?: number
  columns?: number
}

type ControlMessage = {
  type?: string
  attachment?: number
  offset?: number
  error?: string
  state?: TerminalState
}

const encoder = new TextEncoder()
const PANEL_FONT = 12
const MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"
const CHUNK_BYTES = 32 * 1024
const MAX_BUFFERED_BYTES = 1024 * 1024
const MAX_PENDING_BYTES = 16 * 1024 * 1024
const REPLAY_DEADLINE_MS = 30_000
const RESTART_POLL_MS = 250
const RESTART_DEADLINE_MS = 90_000
const PHONE_WIDTH = 760
const PHONE_FLOOR = 9
const RESET = encoder.encode("\x1bc")

export function reconnectDelay(retries: number): number {
  return Math.min(10_000, 500 * 2 ** (retries - 1))
}

// Timing marks that the browser performance tooling reads.
const ZOOM_KEY = "agentpack-terminal-zoom"

// A chosen zoom survives reloads and applies to every terminal; absent means Fit.
function storedZoom(): number | undefined {
  try {
    return Number(localStorage.getItem(ZOOM_KEY)) || undefined
  } catch {
    return undefined
  }
}

function storeZoom(size: number | undefined) {
  try {
    if (size) localStorage.setItem(ZOOM_KEY, String(size))
    else localStorage.removeItem(ZOOM_KEY)
  } catch {
    // Private windows may refuse storage; the zoom then lasts for this tab.
  }
}

function terminalMark(name: string) {
  performance.mark(`agentpack:terminal:${name}`)
  console.debug("agentpack terminal timing", name, Math.round(performance.now()))
}

// data-theme wins; without it the system appearance decides, as the shell's CSS does.
function terminalTheme(systemDark: boolean): ITheme {
  const appearance = document.documentElement.dataset.theme
  const dark = appearance === "dark" || (!appearance && systemDark)
  return dark
    ? { background: "#171b22", foreground: "#e6e8ed", cursor: "#e6e8ed", selectionBackground: "#ffffff40" }
    : {
        background: "#ffffff",
        foreground: "#202124",
        cursor: "#202124",
        selectionBackground: "#0969da40",
        black: "#202124",
        red: "#a31515",
        green: "#116329",
        yellow: "#7d4e00",
        blue: "#0550ae",
        magenta: "#8250df",
        cyan: "#006b75",
        white: "#d0d7de",
        brightBlack: "#57606a",
        brightRed: "#cf222e",
        brightGreen: "#1a7f37",
        brightYellow: "#9a6700",
        brightBlue: "#0969da",
        brightMagenta: "#a475f9",
        brightCyan: "#007c8a",
        brightWhite: "#ffffff",
      }
}

// The worker's replies (DA, DSR, color queries) belong to the responder only. Other viewers swallow them.
function registerReplyHandlers(term: Terminal, canRespond: () => boolean) {
  const consume = () => !canRespond()
  for (const id of [{ final: "c" }, { prefix: ">", final: "c" }, { final: "n" }, { prefix: "?", final: "n" }, { intermediates: "$", final: "p" }, { prefix: "?", intermediates: "$", final: "p" }]) term.parser.registerCsiHandler(id, consume)
  term.parser.registerCsiHandler({ final: "t" }, (params) => typeof params[0] === "number" && [14, 16, 18].includes(params[0]) && consume())
  term.parser.registerOscHandler(4, (data) => data.split(";").some((part, index) => index % 2 === 1 && part === "?") && consume())
  for (const id of [10, 11, 12]) term.parser.registerOscHandler(id, (data) => data.split(";").includes("?") && consume())
  term.parser.registerDcsHandler({ intermediates: "$", final: "q" }, consume)
}

// One terminal for one session: owns the xterm instance, the worker WebSocket, and the detached
// element xterm draws into. The pool keeps it alive across pane mounts; `detach` only removes the
// element, so output keeps arriving while the session is hidden.
export class TerminalSession {
  readonly #machine: string
  #sessionId: string | undefined
  readonly #element = document.createElement("div")
  readonly #listeners = new Set<() => void>()
  readonly #appearance = matchMedia("(prefers-color-scheme: dark)")
  #listed = true
  #stage: HTMLElement | null = null
  #panel = false
  #panelGrid = ""
  #term: Terminal | null = null
  #socket: WebSocket | null = null
  #observer: ResizeObserver | null = null
  #frame = 0
  #attachment = 0
  #state: TerminalState | null = null
  #replayComplete = true
  #firstFrameMarked = false
  // Bytes of the session's output the terminal has received, in the worker's offset space.
  #position = 0
  #retries = 0
  // Bumped per connection so stale socket callbacks see they are obsolete.
  #generation = 0
  // Bumped on teardown so pending reconnect and restart timers see the session is gone.
  #restartToken = 0
  #fit = true
  #busy = true
  #hasScreen = false
  #error: string | undefined
  #dialStarted = 0
  #flushingInput = false
  readonly #input = new TerminalInputQueue()
  #banner = ""
  #snapshot: TerminalSnapshot

  constructor(machine: string, sessionId?: string) {
    this.#machine = machine
    this.#sessionId = sessionId
    this.#snapshot = this.#build()
  }

  readonly subscribe = (listener: () => void) => {
    this.#listeners.add(listener)
    return () => {
      this.#listeners.delete(listener)
    }
  }

  readonly getSnapshot = () => this.#snapshot

  setListed(listed: boolean) {
    this.#listed = listed
  }

  // Opens a new socket that resumes at the current position; the terminal and its element stay.
  reconnect() {
    this.#dialStarted = 0
    if (this.#term) this.#connect(true)
  }

  takeInput(source: TerminalSession) {
    if (!source.#input.pending) return
    this.#input.append(source.#input)
    this.#flushInput()
  }

  setSessionId(sessionId: string) {
    if (this.#sessionId === sessionId) return
    this.#sessionId = sessionId
    if (this.#term) this.#connect(false)
  }

  // First attach opens the terminal and the socket. Later attaches only move the element back in.
  attach(stage: HTMLElement, { panel = false, focus = true } = {}) {
    this.#stage = stage
    this.#panel = panel
    this.#panelGrid = ""
    stage.append(this.#element)
    if (this.#term) this.#term.refresh(0, this.#term.rows - 1)
    else this.#openFresh()
    this.#observer = new ResizeObserver(() => this.#queueFit())
    this.#observer.observe(stage)
    this.#appearance.addEventListener("change", this.#onAppearance)
    this.#onAppearance()
    this.#expose()
    this.#refit()
    // Arrow keys walk the list and open rows on the way. Taking focus here would send the next arrow to the agent.
    if (focus && !document.activeElement?.matches("[data-source-row]:focus-visible")) this.#term?.focus()
    this.#publish()
  }

  // Keeps the connection and the terminal state; only the on-screen element leaves.
  detach(stage?: HTMLElement) {
    if (stage && stage !== this.#stage) return
    this.#unexpose()
    this.#observer?.disconnect()
    this.#observer = null
    cancelAnimationFrame(this.#frame)
    this.#appearance.removeEventListener("change", this.#onAppearance)
    this.#element.remove()
    this.#stage = null
  }

  dispose() {
    this.detach()
    this.#teardown()
    this.#input.clear()
    this.#publish()
  }

  focus() {
    this.#term?.focus()
  }

  copy() {
    const text = this.#term?.getSelection()
    if (text) void (navigator.clipboard?.writeText(text) ?? Promise.reject()).catch(() => this.#notice("Copy was blocked by the browser. Clipboard access needs HTTPS."))
  }

  paste() {
    void (navigator.clipboard?.readText() ?? Promise.reject()).then(
      (text) => this.#term?.paste(text),
      () => this.#notice("Paste was blocked by the browser. Clipboard access needs HTTPS."),
    )
  }

  selectAll() {
    this.#term?.selectAll()
  }

  clearSelection() {
    this.#term?.clearSelection()
  }

  zoom(delta: number) {
    this.#setFont(nudgeFont(this.#term?.options.fontSize ?? BASE_FONT, delta))
  }

  actualSize() {
    this.#setFont(BASE_FONT)
  }

  fitToStage() {
    this.#fit = true
    storeZoom(undefined)
    this.#refit()
    this.#publish()
  }

  readonly #onAppearance = () => {
    if (this.#term) this.#term.options.theme = terminalTheme(this.#appearance.matches)
  }

  #build(): TerminalSnapshot {
    const term = this.#term
    return {
      busy: this.#busy,
      loading: this.#busy && !this.#hasScreen && !this.#error,
      error: this.#error,
      banner: this.#banner,
      fontSize: term?.options.fontSize ?? BASE_FONT,
      fit: this.#fit,
      mouseOwned: term ? term.modes.mouseTrackingMode !== "none" : false,
      shellCommand: this.#state?.shell_command,
      ended: this.#state?.running === false && !this.#state.restarting,
      connected: this.#socket?.readyState === WebSocket.OPEN && this.#replayComplete && this.#state?.running === true,
      canType: this.#acceptsInput(),
      rows: this.#state?.rows,
      columns: this.#state?.columns,
    }
  }

  #publish() {
    this.#snapshot = this.#build()
    for (const listener of this.#listeners) listener()
  }

  #notice(message: string) {
    this.#banner = message
    this.#publish()
  }

  #setFont(size: number) {
    if (!this.#term) return
    this.#fit = false
    this.#term.options.fontSize = size
    storeZoom(size)
    this.#publish()
  }

  #queueFit() {
    cancelAnimationFrame(this.#frame)
    this.#frame = requestAnimationFrame(() => this.#refit())
  }

  #refit() {
    const term = this.#term
    const stage = this.#stage
    if (!term || !stage) return
    const screen = () => this.#element.querySelector<HTMLElement>(".xterm-screen")
    const before = term.options.fontSize
    if (this.#panel) {
      if (before !== PANEL_FONT) {
        term.options.fontSize = PANEL_FONT
        this.#queueFit()
        this.#publish()
        return
      }
      // The responding shell viewer can change its grid. Other viewers keep that grid.
      if (!this.#canRespond() || !this.#controls()) return
      const box = screen()?.getBoundingClientRect()
      if (!box?.width || !box.height || !stage.clientWidth || !stage.clientHeight) return
      const columns = Math.min(1000, Math.max(2, Math.floor(stage.clientWidth * term.cols / box.width)))
      const rows = Math.min(1000, Math.max(2, Math.floor(stage.clientHeight * term.rows / box.height)))
      const size = `${rows}x${columns}`
      if (size === this.#panelGrid || rows === term.rows && columns === term.cols) return
      this.#panelGrid = size
      this.#socket?.send(JSON.stringify({ action: "resize", rows, columns }))
    } else if (this.#fit) {
      const floor = window.innerWidth <= PHONE_WIDTH ? PHONE_FLOOR : MIN_FONT
      fitFont(term, stage, screen, floor)
      if (term.options.fontSize !== before) this.#publish()
    }
  }

  // Tests read the attached terminal through this hook; it follows the session on screen.
  #expose() {
    if (navigator.webdriver && this.#term && this.#stage) window.__agentpackTerminal = this.#term
  }

  #unexpose() {
    if (navigator.webdriver && window.__agentpackTerminal === this.#term) delete window.__agentpackTerminal
  }

  #teardown() {
    this.#unexpose()
    this.#restartToken++
    this.#generation++
    this.#retries = 0
    const socket = this.#socket
    this.#socket = null
    socket?.close()
    this.#term?.dispose()
    this.#term = null
    this.#attachment = 0
    this.#state = null
    this.#replayComplete = true
    this.#busy = false
    this.#dialStarted = 0
  }

  #openFresh() {
    this.#element.replaceChildren()
    this.#fit = true
    const stored = storedZoom()
    this.#fit = stored === undefined
    const term = new Terminal({
      cols: 80,
      rows: 24,
      cursorBlink: true,
      fontFamily: MONO,
      fontSize: this.#panel ? PANEL_FONT : stored ?? BASE_FONT,
      scrollback: 5000,
      allowProposedApi: true,
      // Off unless asked for: in this mode xterm leaves typed text in its input element until Enter, and any
      // IME, autocorrect or dictation event then resends that whole line to the agent.
      screenReaderMode: screenReaderEnabled(),
      disableStdin: false,
      macOptionClickForcesSelection: true,
      theme: terminalTheme(this.#appearance.matches),
    })
    term.loadAddon(new Unicode11Addon())
    term.unicode.activeVersion = "11"
    term.loadAddon(new WebLinksAddon())
    term.open(this.#element)
    term.onData((data) => this.#sendInput(data))
    term.onBinary((data) => this.#sendInput(Uint8Array.from(data, (character) => character.charCodeAt(0))))
    term.onWriteParsed(() => {
      const mouseOwned = term.modes.mouseTrackingMode !== "none"
      if (mouseOwned !== this.#snapshot.mouseOwned) this.#publish()
    })
    term.attachCustomKeyEventHandler((event) => this.#key(term, event))
    registerReplyHandlers(term, () => this.#canRespond())
    this.#term = term
    this.#expose()
    void this.#loadWebgl(term)
    this.#connect(false)
    this.#refit()
  }

  // The DOM renderer stays if WebGL is missing, fails to start, or the context is lost.
  async #loadWebgl(term: Terminal) {
    // Software GL costs browser tests most of a terminal's start-up, and input and selection do not depend on the renderer.
    if (navigator.webdriver) return
    try {
      // Dynamic so the WebGL addon ships as its own chunk; the lazy terminal budget excludes it.
      const { WebglAddon } = await import("@xterm/addon-webgl")
      if (this.#term !== term) return
      const addon = new WebglAddon()
      addon.onContextLoss(() => addon.dispose())
      term.loadAddon(addon)
    } catch {
      // Silent by design: the DOM renderer is the fallback.
    }
  }

  #key(term: Terminal, event: KeyboardEvent): boolean {
    if (event.type !== "keydown") return true
    const key = event.key.toLowerCase()
    if (event.ctrlKey && event.shiftKey && key === "c") {
      event.preventDefault()
      this.copy()
      return false
    }
    if (event.ctrlKey && event.shiftKey && key === "v") {
      event.preventDefault()
      this.paste()
      return false
    }
    // Ctrl+Shift+K opens the command palette (the shell handles it); Ctrl+K stays the shell's kill-line.
    if (event.ctrlKey && event.shiftKey && key === "k") return false
    if ((event.ctrlKey || event.metaKey) && key === "c" && term.hasSelection()) {
      // macOS only dispatches the native copy event for ⌘C.
      if (event.ctrlKey && !event.metaKey && /Mac/.test(navigator.platform)) {
        event.preventDefault()
        this.copy()
      }
      return false
    }
    return true
  }

  #canRespond(): boolean {
    return this.#replayComplete && this.#state?.shared_input === true && this.#state.responder === this.#attachment && !!this.#attachment
  }

  #controls(): boolean {
    return this.#socket?.readyState === WebSocket.OPEN && !!this.#attachment && this.#state?.shared_input === true && !!this.#state?.running && this.#replayComplete
  }

  #acceptsInput(): boolean {
    return !this.#state || this.#state.restarting || (this.#state.running && this.#state.shared_input === true)
  }

  #sendInput(data: string | Uint8Array<ArrayBuffer>) {
    if (!this.#acceptsInput()) return
    if (!this.#input.push(data)) {
      this.#error = "Couldn't buffer more terminal input"
      this.#publish()
      return
    }
    this.#flushInput()
  }

  #flushInput() {
    const socket = this.#socket
    if (!socket || this.#flushingInput || !this.#controls()) return
    this.#input.flush((bytes) => socket.send(bytes), () => socket.bufferedAmount <= MAX_BUFFERED_BYTES)
    if (this.#input.pending) {
      this.#flushingInput = true
      window.setTimeout(() => {
        this.#flushingInput = false
        this.#flushInput()
      }, 100)
    }
  }

  #updateState(value?: TerminalState) {
    const responderChanged = value && value.responder !== this.#state?.responder
    if (value) this.#state = value
    const current = this.#state
    const term = this.#term
    if (value && term && current && current.rows > 0 && current.columns > 0 && (term.rows !== current.rows || term.cols !== current.columns)) {
      term.resize(current.columns, current.rows)
      this.#refit()
    }
    if (term) term.options.disableStdin = !this.#acceptsInput()
    this.#flushInput()
    if (this.#panel && responderChanged) {
      this.#panelGrid = ""
      this.#queueFit()
    }
    if (current?.running && current.shared_input !== true && this.#socket?.readyState === WebSocket.OPEN) this.#banner = "Start a new session to enable shared input."
    this.#publish()
  }

  // A reconnect asks the worker to resume at `position`. The worker answers with the offset it
  // actually resumed from; only a different offset means the screen must be reset before the replay.
  #connect(reconnecting: boolean) {
    const term = this.#term
    const sessionId = this.#sessionId
    if (!term || !sessionId) return
    this.#dialStarted ||= Date.now()
    const previous = this.#socket
    this.#socket = null
    previous?.close()
    const generation = ++this.#generation
    const since = this.#position
    this.#attachment = 0
    this.#panelGrid = ""
    this.#replayComplete = false
    this.#firstFrameMarked = false
    this.#busy = true
    this.#banner = ""
    this.#error = undefined

    const url = new URL(`/api/sessions/${encodeURIComponent(sessionId)}/terminal`, location.href)
    if (this.#machine !== LOCAL) url.searchParams.set("node", this.#machine)
    if (reconnecting) url.searchParams.set("since", String(since))
    const traceparent = traceRequest()
    const trace = traceparent.slice(3, 35)
    url.searchParams.set("traceparent", traceparent)
    url.protocol = location.protocol === "https:" ? "wss:" : "ws:"
    const socket = new WebSocket(url)
    this.#socket = socket
    socket.binaryType = "arraybuffer"
    const failAttach = () => {
      recordAPI("GET", url.pathname, traceparent, 0)
      this.#busy = false
      this.#error = `Couldn't attach to this terminal · Trace ${trace}`
      this.#publish()
    }
    const replayDeadline = setTimeout(() => {
      if (this.#socket !== socket || this.#replayComplete) return
      failAttach()
      socket.close()
    }, Math.max(0, REPLAY_DEADLINE_MS - (Date.now() - this.#dialStarted)))
    let pendingOutput = 0
    let receivedFrame = false
    let replayReceived = false
    let resetBeforeReplay = false
    const finishReplay = () => {
      if (this.#socket !== socket || generation !== this.#generation || !replayReceived || pendingOutput || (this.#state?.shared_input !== true && !receivedFrame) || this.#replayComplete) return
      this.#replayComplete = true
      clearTimeout(replayDeadline)
      this.#busy = false
      this.#hasScreen = true
      this.#dialStarted = 0
      this.#updateState()
      if (this.#panel) this.#queueFit()
      terminalMark("replay_complete")
    }

    socket.onopen = () => {
      if (generation === this.#generation && this.#socket === socket) terminalMark("socketopen")
    }
    socket.onmessage = (event: MessageEvent) => {
      if (this.#socket !== socket || generation !== this.#generation) return
      if (event.data instanceof ArrayBuffer) {
        receivedFrame = true
        if (!this.#firstFrameMarked) {
          this.#firstFrameMarked = true
          terminalMark("firstframe")
        }
        const length = event.data.byteLength
        pendingOutput += length
        if (pendingOutput > MAX_PENDING_BYTES) {
          this.#error = "Output exceeded this browser’s buffer"
          this.#busy = false
          this.#publish()
          socket.close()
          return
        }
        this.#position += length
        if (resetBeforeReplay) {
          resetBeforeReplay = false
          term.write(RESET)
        }
        term.write(new Uint8Array(event.data), () => {
          pendingOutput -= length
          finishReplay()
        })
        return
      }
      try {
        const message = JSON.parse(event.data) as ControlMessage
        if (message.attachment) this.#attachment = message.attachment
        if (message.type === "attached") {
          terminalMark("attached")
          const offset = message.offset ?? 0
          // The last frame stays up until the replay's first bytes arrive; the reset is written just before them.
          resetBeforeReplay = reconnecting && offset !== since
          this.#position = offset
        }
        if (message.type === "attached" && message.state?.shared_input !== true) replayReceived = true
        if (message.type === "replay_complete") {
          replayReceived = true
          finishReplay()
        }
        if (message.type === "attached" && this.#retries) {
          this.#retries = 0
          this.#banner = ""
        }
        const previouslyWritable = this.#controls()
        if (message.type === "attached" && message.offset && !(reconnecting && message.offset === since)) this.#banner = "Earlier output was truncated. Showing the available terminal history."
        if (message.error) this.#error = `${message.error} · Trace ${trace}`
        if (message.type === "ended" && message.state?.restarting) void this.#reconnectAfterRestart()
        if (message.state) this.#updateState(message.state)
        if (!previouslyWritable && this.#controls()) this.#refit()
        this.#publish()
      } catch {
        this.#error = `The terminal sent an invalid control message · Trace ${trace}`
        this.#publish()
        socket.close()
      }
    }
    socket.onclose = () => {
      clearTimeout(replayDeadline)
      if (this.#socket !== socket) return
      this.#attachment = 0
      this.#socket = null
      this.#updateState()
      const state = this.#state
      if (state?.running === false) this.#busy = false
      if (this.#error && !this.#busy) return
      // A restarting agent is handled by the restart poll, not by a socket reconnect.
      if (!state?.restarting && state?.running !== false && this.#listed) {
        // Networks drop (gateway restarts, tailnet hiccups); the worker replays output, so retry quietly.
        this.#dialStarted ||= Date.now()
        if (Date.now() - this.#dialStarted >= REPLAY_DEADLINE_MS) {
          failAttach()
          return
        }
        this.#retries++
        const delay = reconnectDelay(this.#retries)
        const token = this.#restartToken
        this.#busy = true
        this.#replayComplete = false
        this.#publish()
        setTimeout(() => {
          if (this.#restartToken === token && this.#generation === generation) this.#connect(true)
        }, delay)
      } else if (state?.running !== false) {
        this.#busy = false
      }
      this.#publish()
    }
    this.#publish()
  }

  // Polls until the agent's new process is listed, then opens a fresh terminal for it.
  async #reconnectAfterRestart() {
    const token = this.#restartToken
    const deadline = Date.now() + RESTART_DEADLINE_MS
    let lastError: unknown
    while (Date.now() < deadline) {
      await new Promise<void>((resolve) => setTimeout(resolve, RESTART_POLL_MS))
      if (this.#restartToken !== token) return
      try {
        const sessions = await api<SessionInfo[]>("/api/sessions", { machine: this.#machine })
        if (this.#restartToken !== token) return
        const replacement = sessions.find((session) => session.id === this.#sessionId)
        if (replacement?.state && !replacement.state.restarting) {
          const focused = this.#element.contains(document.activeElement)
          this.#teardown()
          this.#openFresh()
          if (focused) this.focus()
          return
        }
      } catch (error) {
        lastError = error
      }
    }
    if (this.#restartToken === token) {
      const trace = traceOf(lastError)
      this.#error = `Couldn't reconnect after the agent restarted${trace ? ` · Trace ${trace}` : ""}`
      this.#publish()
    }
  }
}

// The socket can only take keystrokes after replay. Keep the same ordered bytes across reconnects.
export class TerminalInputQueue {
  #chunks: Uint8Array<ArrayBuffer>[] = []
  #bytes = 0

  get pending() { return this.#bytes > 0 }

  push(data: string | Uint8Array<ArrayBuffer>) {
    const bytes = typeof data === "string" ? encoder.encode(data) : data
    if (this.#bytes + bytes.length > MAX_BUFFERED_BYTES) return false
    for (let offset = 0; offset < bytes.length; offset += CHUNK_BYTES) this.#chunks.push(bytes.subarray(offset, offset + CHUNK_BYTES))
    this.#bytes += bytes.length
    return true
  }

  flush(send: (bytes: Uint8Array<ArrayBuffer>) => void, writable: () => boolean) {
    let sent = 0
    try {
      for (const chunk of this.#chunks) {
        if (!writable()) break
        send(chunk)
        this.#bytes -= chunk.length
        sent++
      }
    } finally {
      this.#chunks.splice(0, sent)
    }
  }

  append(source: TerminalInputQueue) {
    for (const chunk of source.#chunks) this.#chunks.push(chunk)
    this.#bytes += source.#bytes
    source.clear()
  }

  clear() {
    this.#chunks = []
    this.#bytes = 0
  }
}
