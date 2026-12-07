import { useState } from "react"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { meta, word } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import { forget } from "./context"
import { updateThread, type Memory } from "./store"

export const act = cn(word, "shrink-0 self-baseline")

/** One remembered fact with where it came from and what you can do to it. */
export function Fact({ threadId, memory, onRemove, removed }: { threadId: string; memory: Memory; onRemove?: () => void; removed?: boolean }) {
  const [draft, setDraft] = useState<string | null>(null)
  const [sure, setSure] = useState(false)
  const save = () => {
    const text = draft?.trim()
    if (text) updateThread(threadId, (thread) => ({ ...thread, memories: thread.memories?.map((row) => (row.id === memory.id ? { ...row, text, source: "your correction" } : row)) }))
    setDraft(null)
  }
  return (
    <li className="py-(--s2) text-(length:--t-small) leading-5">
      {draft === null ? <p className={cn(removed && "text-(--text2) line-through")}>{memory.text}</p> : (
        <input autoFocus aria-label="Correct memory" value={draft} onChange={(event) => setDraft(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter") save(); if (event.key === "Escape") setDraft(null) }} onBlur={save}
          className="w-full border-0 border-b-2 border-(--edge) bg-transparent outline-none" />
      )}
      <p className="flex flex-wrap items-baseline gap-x-(--s5)">
        <span className={cn(meta, "me-auto min-w-0", onRemove && "basis-full")}>{memory.scope} · {memory.source}{removed && " · dropped from this thread"}</span>
        {onRemove ? !removed && <button type="button" className={act} onClick={onRemove}>Drop from this thread</button>
          : <button type="button" className={act} onClick={() => setDraft(memory.text)}>Correct</button>}
        <button type="button" className={act} onClick={() => setSure(true)}>Forget</button>
      </p>
      <ConfirmAlert open={sure} onOpenChange={setSure}>
        <ConfirmAlertContent title="Forget this?" description="The messages it came from stay in their thread." destructiveLabel="Forget"
          onConfirm={() => updateThread(threadId, (thread) => forget(thread, memory.id))} />
      </ConfirmAlert>
    </li>
  )
}
