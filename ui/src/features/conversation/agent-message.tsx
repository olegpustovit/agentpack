import type { MouseEvent, ReactNode } from "react"
import { useNavigate } from "@tanstack/react-router"
import { SessionCard, useNodeMachine } from "@/features/sessions/session-card"
import { copyText } from "@/lib/hud"
import { renderAgentBlocks, useHighlighter, type SessionBlock } from "./agent-markdown"
import { stripAgentText } from "./agent-text"

const mdClass =
  "md max-w-none text-(length:--fs-sm) text-(--fg) [&>*+*]:mt-(--s4) [&_ol]:list-decimal [&_ol]:pl-(--s7) [&_ul]:list-disc [&_ul]:pl-(--s7) [&_li+li]:mt-(--s1) [&_li>ol]:mt-(--s1) [&_li>ul]:mt-(--s1) [&_h1]:font-semibold [&_h2]:font-semibold [&_h3]:font-semibold [&_blockquote]:border-l-2 [&_blockquote]:border-(--sep) [&_blockquote]:pl-(--s5) [&_blockquote]:text-(--fg2) [&_a[href]]:text-(--accent) [&_a[href]:hover]:underline  [&_code]:bg-(--track) [&_code]:px-(--s1) [&_pre]:overflow-x-auto  [&_pre]:bg-(--track) [&_pre]:p-(--s3) [&_.code-block]:overflow-hidden  [&_.code-block]:bg-(--track) [&_.code-block_pre]:rounded-none [&_.code-block_pre]:pt-0 [&_.code-head]:flex [&_.code-head]:items-center [&_.code-head]:justify-between [&_.code-head]:px-(--s3) [&_.code-head]:py-(--s1) [&_.code-head]:text-(length:--fs-xs) [&_.code-head]:text-(--fg3)  [&_.code-head_button]:px-(--s2) [&_.code-head_button:hover]:bg-(--hover) [&_.code-head_button:hover]:text-(--fg)"

// Copy buttons live inside sanitized HTML, so one delegated handler serves them all.
function copyCode(event: MouseEvent<HTMLDivElement>) {
  const button = (event.target as HTMLElement).closest("[data-copy-code]")
  const code = button?.closest(".code-block")?.querySelector("code")?.textContent
  if (!button || code === undefined || code === null) return
  void copyText(code, "Couldn't copy. Select the code and copy it manually.").then((copied) => {
    if (!copied) return
    button.textContent = "Copied"
    setTimeout(() => (button.textContent = "Copy"), 1500)
  })
}

export function AgentMessageBody({ text, streaming = false, filePrefix }: { text: string; streaming?: boolean; filePrefix?: string }) {
  const cleaned = stripAgentText(text)
  const highlighter = useHighlighter()
  let blocks: (string | SessionBlock)[] = []
  if (cleaned) {
    try {
      blocks = renderAgentBlocks(cleaned, streaming, highlighter, filePrefix)
    } catch {
      blocks = []
    }
  }
  if (blocks.length > 0) {
    return (
      <SessionLinks linked={blocks.some((block) => typeof block !== "string" || block.includes("data-session-link"))}>
        {/* Keyed by position: a finished block's HTML never changes, so React keeps its DOM and selection. */}
        {blocks.map((block, index) => typeof block === "string"
          ? <div key={index} dangerouslySetInnerHTML={{ __html: block }} />
          : <SessionCard key={index} kind="Session" node={block.node} sessionId={block.session} title={block.label} state="" />)}
      </SessionLinks>
    )
  }
  return <p className="text-(length:--fs-sm) text-(--fg) whitespace-pre-wrap">{cleaned}</p>
}

function SessionLinks({ linked, children }: { linked: boolean; children: ReactNode }) {
  return linked ? <Routed>{children}</Routed> : <div className={mdClass} onClick={copyCode}>{children}</div>
}

// Only replies with a session reference need the router: an inline reference opens in the app, like the card.
function Routed({ children }: { children: ReactNode }) {
  const navigate = useNavigate()
  const machineOf = useNodeMachine()
  return (
    <div className={mdClass} onClick={(event) => {
      copyCode(event)
      const link = event.target instanceof Element && !event.metaKey && !event.ctrlKey ? event.target.closest<HTMLAnchorElement>("a[data-session-link]") : null
      const [, node, sessionId] = link?.getAttribute("href")?.split("/").slice(1) ?? []
      if (!link || !node || !sessionId) return
      event.preventDefault()
      void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: machineOf(node), sessionId } })
    }}>{children}</div>
  )
}
