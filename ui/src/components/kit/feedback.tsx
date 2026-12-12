import { useState, type ComponentProps, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { errorText, traceOf } from "@/lib/api";
import { clock } from "@/lib/goal";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";

// A sentence and its action. Tones differ by weight and word colour; no box, no icon.
const tones = { info: "text-(--text2)", warn: "font-semibold text-(--text)", danger: "font-semibold text-(--danger)" } as const;

export function Banner({ tone = "info", action, children, className }: { tone?: keyof typeof tones; action?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <div
      role={tone === "info" ? "status" : "alert"}
      data-slot="banner"
      data-tone={tone}
      className={cn("flex min-w-0 flex-wrap items-center gap-x-(--s5) px-(--margin) py-(--s3) text-(length:--fs)", className)}
    >
      <span className={cn("min-w-0", tones[tone])}>{children}</span>
      {action}
    </div>
  );
}

export function LoadError({ what, error, retry, className }: { what: string; error: unknown; retry: () => void; className?: string }) {
  const trace = traceOf(error)
  return (
    <Banner tone="danger" className={className} action={<Button variant="ghost" onClick={retry}>Retry</Button>}>
      {`Couldn't load ${what}: ${errorText(error)}`} {trace && <code>{trace}</code>}
    </Banner>
  )
}

// `icon` is accepted and ignored.
export function Empty({ title, children, className }: { icon?: ReactNode; title: string; children: ReactNode; className?: string }) {
  return (
    <div className={cn("flex max-w-(--measure) flex-col items-start gap-(--s4) px-(--margin) py-(--s8) text-left", className)}>
      <p className="text-(length:--t-head) leading-tight font-semibold tracking-[-.02em]">{title}</p>
      <p className="text-(length:--fs) text-(--text2)">{children}</p>
    </div>
  );
}

export function RowSkeleton({ className }: { lines?: 1 | 2; className?: string }) {
  return <div aria-hidden className={cn("row-skeleton max-w-full", className)} />;
}

/** `face` (a crew agent acting out the step) takes the progress line's place. */
export function Working({ label, since, className, hideLabel, hideElapsed, wrapLabel, face }: { label: ReactNode; since?: number; className?: string; hideLabel?: boolean; hideElapsed?: boolean; wrapLabel?: boolean; face?: ReactNode }) {
  const [mountedAt] = useState(Date.now);
  const now = useNow(!hideElapsed);
  return (
    <span role="status" data-slot="thread-working" className={cn("flex min-w-0 items-center gap-(--s3) text-(length:--t-meta) text-(--text2)", className)}>
      {face ?? <span aria-hidden className="progress-line w-6 shrink-0" />}
      <span className={hideLabel ? "sr-only" : cn("min-w-0", wrapLabel ? "[overflow-wrap:anywhere]" : "truncate")}>{label}</span>
      {!hideElapsed && <span aria-hidden className="shrink-0 tabular-nums">{clock(Math.max(0, now - (since ?? mountedAt)))}</span>}
    </span>
  );
}

export function Kbd({ className, ...props }: ComponentProps<"kbd">) {
  return (
    <kbd
      className={cn("font-(family-name:--mono) text-(length:--fs-xs) text-(--fg3)", className)}
      {...props}
    />
  );
}

// The person's own result, already in place while the server catches up (ui/STATES.md: Pending).
export function Pending({ pending, children, className }: { pending: boolean; children: ReactNode; className?: string }) {
  return (
    <span data-pending={pending || undefined} aria-busy={pending || undefined} className={cn("transition-opacity", pending && "opacity-60", className)}>
      {children}
    </span>
  );
}
