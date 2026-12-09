import { Button } from "@/components/ui/button"
import { Pending } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { errorText, traceOf } from "@/lib/api"

// One attached file, in the composer and the New session sheet.
export function AttachmentRow({ name, previewUrl, disabled, pending = false, error, retry, onRemove }: {
  name: string
  previewUrl: string
  disabled?: boolean
  pending?: boolean
  error?: Error
  retry?: () => void
  onRemove: () => void
}) {
  const trace = traceOf(error)
  return (
    <div data-context-row className="flex items-center gap-(--s2)  border-[0.5px] border-(--sep) bg-(--window) p-(--s2)">
      {previewUrl && <img src={previewUrl} alt="" className="h-12 w-16  object-cover" />}
      <Pending pending={pending} className="min-w-0 flex-1 truncate text-(length:--fs-xs) text-(--fg2)">
        {!pending && !error && <>{previewUrl ? "Image attached" : "File attached"} · </>}{name}
      </Pending>
      {error && <FieldError>Couldn't attach {name}. {errorText(error)}{trace && <> · Trace <code>{trace}</code></>}</FieldError>}
      {error && retry && <Button type="button" size="sm" data-context-label="Retry" onClick={retry}>Retry</Button>}
      <Button type="button" size="sm" variant="ghost" aria-label={`Remove ${name}`} data-context-label="Remove" data-context-danger disabled={disabled} onClick={onRemove}>
        Remove
      </Button>
    </div>
  )
}
