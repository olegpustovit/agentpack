import { useNavigate } from "@tanstack/react-router"
import { useRef, useState } from "react"
import { AttachmentRow } from "@/features/conversation/attachment-row"
import { useCrew } from "@/features/crew/store"
import { hero, pane, pick, primary, word } from "@/features/sessions/galley"
import { Picker } from "@/features/sessions/picker"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { cn } from "@/lib/utils"
import { Face } from "./faces"
import { addThread } from "./store"

export function NewThread({ first: wanted }: { first?: string }) {
  const { agents } = useCrew()
  const navigate = useNavigate()
  const phone = useIsPhone()
  const fileRef = useRef<HTMLInputElement>(null)
  const [picked, setPicked] = useState(() => agents.some((agent) => agent.id === wanted) ? [wanted!] : agents.slice(0, 1).map((agent) => agent.id))
  const [text, setText] = useState("")
  const [files, setFiles] = useState<File[]>([])
  const [tried, setTried] = useState(false)
  const missing = !picked.length ? "Choose an agent first." : !text.trim() ? "Write a message first." : ""
  const choice = (id: string) => {
    const agent = agents.find((row) => row.id === id)!
    return { value: id, label: agent.name, detail: agent.job, icon: <Face agent={agent} size={20} /> }
  }
  const rest = agents.filter((agent) => !picked.includes(agent.id)).map((agent) => agent.id)
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <form aria-label="New thread" className={cn(pane, "gap-(--s6)")}
        onSubmit={(event) => {
          event.preventDefault()
          const first = text.trim()
          if (missing) return setTried(true)
          const id = `thread-${Date.now()}`
          addThread({ id, title: first.split("\n")[0]!.slice(0, 48), agents: picked, at: Date.now(), items: [
            { kind: "user_message_chunk", seq: 1, data: { text: { text: first } } },
            { kind: "agent_message_chunk", seq: 2, data: { by: picked[0], text: { text: "On it." } } },
          ] })
          void navigate({ to: "/agents/t/$threadId", params: { threadId: id } })
        }}>
        <h1 className={hero}>New thread</h1>
        <p className="flex flex-wrap items-baseline gap-x-(--s4) text-[20px] leading-[1.7] tracking-[-0.015em] text-(--text2)">
          With
          {picked.map((id) => (
            <span key={id} className="inline-flex items-baseline gap-(--s3) font-[650] text-(--text)">
              {choice(id).label}
              <button type="button" aria-label={`Remove ${choice(id).label}`} className="cursor-pointer px-(--s2) hover:bg-(--press)" onClick={() => setPicked(picked.filter((row) => row !== id))}>×</button>
            </span>
          ))}
          {rest.length > 0 && <Picker label="Add agent" className={pick} value="add" items={rest.map(choice)} onPick={(next) => setPicked([...picked, next])} />}
        </p>
        <div className="flex flex-col">
          <div className="border-b-2 border-(--edge) bg-(--surface) focus-within:shadow-[0_1px_0_var(--ring)]">
            <textarea autoFocus aria-label="First message" placeholder="Message" rows={3} value={text}
              onChange={(event) => setText(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && (!phone || event.metaKey)) {
                  event.preventDefault()
                  event.currentTarget.form?.requestSubmit()
                }
              }}
              className="block field-sizing-content max-h-[40dvh] min-h-[118px] w-full resize-none bg-transparent p-(--s4) text-(length:--t-chat) outline-none placeholder:text-(--text2)" />
          </div>
          {files.map((file, index) => <AttachmentRow key={index} name={file.name} previewUrl="" onRemove={() => setFiles(files.filter((row) => row !== file))} />)}
          <div className="flex items-center justify-between gap-(--s4) pt-(--s3)">
            <input ref={fileRef} type="file" multiple className="sr-only" aria-label="Files" onChange={(event) => setFiles([...files, ...(event.currentTarget.files ?? [])])} />
            <button type="button" className={cn(word, "self-center")} onClick={() => fileRef.current?.click()}>Attach</button>
            <button type="submit" aria-disabled={Boolean(missing)} className={primary}>Start</button>
          </div>
          {tried && missing && <p role="status" className="pt-(--s2) text-end text-(length:--t-meta) text-(--text2)">{missing}</p>}
        </div>
      </form>
    </div>
  )
}
