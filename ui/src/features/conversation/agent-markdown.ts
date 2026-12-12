import DOMPurify from "dompurify"
import { useSyncExternalStore } from "react"
import { Marked, Renderer, type Token, type Tokens, type TokensList } from "marked"
import { onSignOut } from "@/lib/persist"

// highlight.js and remend load beside the chat instead of inside its chunk. Until they arrive,
// fences render plain and a streaming tail is parsed as typed; finished output re-renders once.
type Highlighter = typeof import("./highlight")
let highlighter: Highlighter | undefined
let mend: ((text: string) => string) | undefined
const listeners = new Set<() => void>()
export const markdownReady: Promise<void> = Promise.all([import("./highlight"), import("remend")]).then(([module, remend]) => {
  highlighter = module
  mend = remend.default
  renderedBlocks.clear()
  for (const listener of listeners) listener()
})

// The highlighter once loaded; pass it on so memoized renders follow the load.
export function useHighlighter(): Highlighter | undefined {
  return useSyncExternalStore((listener) => {
    listeners.add(listener)
    return () => listeners.delete(listener)
  }, () => highlighter)
}

const escapeHTML = (text: string) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")

const markdown = new Marked({ gfm: true, breaks: true })

class AgentRenderer extends Renderer {
  constructor(private readonly filePrefix?: string) {
    super()
  }

  html({ text }: Tokens.HTML | Tokens.Tag) {
    return escapeHTML(text)
  }

  code({ text, lang }: Tokens.Code) {
    // Unlabelled fences stay plain: guessing a language runs every grammar over the block.
    const highlighted = lang ? highlighter?.highlightFence(text, lang) : undefined
    const language = highlighter && highlighted === undefined ? undefined : lang || undefined
    const body = highlighted ?? escapeHTML(text)
    const cls = language ? `hljs language-${language}` : "hljs"
    const label = (language ?? "text").replace(/[^\w+-]/g, "")
    return `<div class="code-block"><div class="code-head"><span>${label}</span><button type="button" data-copy-code aria-label="Copy code">Copy</button></div><pre><code class="${cls}">${body}</code></pre></div>`
  }

  link(token: Tokens.Link) {
    if (/^https?:/i.test(token.href)) return super.link(token)
    if (sessionPath.test(token.href)) return `<a href="${token.href}" data-session-link>${this.parser.parseInline(token.tokens)}</a>`
    const label = this.parser.parseInline(token.tokens)
    const path = localTextPath(token.href)
    if (!this.filePrefix || !path) return label
    const url = escapeHTML(this.filePrefix + encodeURIComponent(path))
    return `<a href="${url}" target="_blank" rel="noopener noreferrer">${label}</a>`
  }
}

function localTextPath(href: string) {
  let path = href.split("#", 1)[0]!.replace(/^file:\/\/(?=\/)/i, "")
  if (/^\/[a-z]:\//i.test(path)) path = path.slice(1)
  try {
    path = decodeURIComponent(path)
  } catch {
    // A literal percent in a file name can be unescaped in Markdown.
  }
  return /^(?:\/(?!\/)|[a-z]:[/\\])/i.test(path) && /\.(?:md|txt)$/i.test(path) ? path : undefined
}

const sanitize = (html: string) => DOMPurify.sanitize(html, {
  FORBID_TAGS: ["img"],
  ADD_ATTR: ["target"],
  ADD_URI_SAFE_ATTR: ["target"],
  ALLOWED_URI_REGEXP: /^(?:https?:|\/api\/sessions\/[\w-]+\/conversation\/file\?|\/sessions\/[\w.:-]+\/session-[A-Za-z0-9]+$)/i,
})

// A session reference (context.ts sessionTag): opens the chat in this app and never messages it.
const sessionPath = /^\/sessions\/([\w.:-]+)\/(session-[A-Za-z0-9]+)$/
const sessionLine = /^\[([^\]\n]+)\]\((\/sessions\/[\w.:-]+\/session-[A-Za-z0-9]+)\)$/

/** A paragraph that is only a session reference, drawn as the session's card. */
export type SessionBlock = { node: string; session: string; label: string }

// One sanitized HTML string per top-level block, or a SessionBlock (one per session per message). While streaming, remend closes half-typed
// syntax first, so a reply never flashes raw ** or an open fence. Finished blocks yield the same
// string on every chunk, so React leaves their DOM (and any selection in it) alone.
// `_highlighter` is the caller's useHighlighter() value, so a memoized render reruns when it loads.
export function renderAgentBlocks(text: string, streaming = false, _highlighter?: Highlighter, filePrefix?: string): (string | SessionBlock)[] {
  const tokens = markdown.lexer(streaming && mend ? mend(text) : text) as TokensList
  const linked = Object.keys(tokens.links).length > 0
  const blocks: (string | SessionBlock)[] = []
  const options = { ...markdown.defaults, renderer: new AgentRenderer(filePrefix) }
  for (const token of tokens as Token[]) {
    if (token.type === "space") continue
    const lines = token.type === "paragraph" ? token.raw.trim().split("\n").map((line) => sessionLine.exec(line.trim())) : []
    if (lines.length && lines.every(Boolean)) {
      for (const line of lines) {
        const [, node, session] = sessionPath.exec(line![2]!)!
        if (!blocks.some((block) => typeof block !== "string" && block.session === session)) blocks.push({ node: node!, session: session!, label: line![1]! })
      }
      continue
    }
    // Reference definitions can cross block boundaries, and file links belong to one chat.
    const key = filePrefix ? `${filePrefix}\0${token.raw}` : token.raw
    const cached = linked ? undefined : renderedBlocks.get(key)
    if (cached !== undefined) {
      blocks.push(cached)
      continue
    }
    const list = [token] as unknown as TokensList
    list.links = tokens.links
    const html = sanitize(markdown.parser(list, options))
    if (!linked) remember(key, html)
    blocks.push(html)
  }
  return blocks
}

// Finished blocks are re-sent on every streamed chunk; parsing and sanitizing them once keeps a chunk O(new text).
const renderedBlocks = new Map<string, string>()
onSignOut(() => renderedBlocks.clear())
const maxRenderedBlocks = 2000

function remember(raw: string, html: string) {
  if (renderedBlocks.size >= maxRenderedBlocks) renderedBlocks.delete(renderedBlocks.keys().next().value!)
  renderedBlocks.set(raw, html)
}
