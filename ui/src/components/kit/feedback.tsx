import { useState, type ComponentProps, type ReactNode } from "react";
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

// `icon` is accepted and ignored.
export function Empty({ title, children, className }: { icon?: ReactNode; title: string; children: ReactNode; className?: string }) {
  return (
    <div className={cn("flex max-w-(--measure) flex-col items-start gap-(--s4) px-(--margin) py-(--s8) text-left", className)}>
      <p className="text-(length:--t-head) leading-tight font-semibold tracking-[-.02em]">{title}</p>
      <p className="text-(length:--fs) text-(--text2)">{children}</p>
    </div>
  );
}

// The Galley loading line fades in after the first 300ms.
export function RowSkeleton({ className }: { lines?: 1 | 2; className?: string }) {
  return <div aria-hidden className={cn("progress-line max-w-full", className)} style={{ animationDelay: "300ms", animationDuration: "200ms" }} />;
}

export function Spinner({ className, ...props }: ComponentProps<"span">) {
  return (
    <span role="status" aria-label="Loading" className={cn("inline-block w-6", className)} {...props}>
      <span aria-hidden className="progress-line" style={{ animationDelay: "0ms" }} />
    </span>
  );
}

export function Working({ label, since, className }: { label: string; since?: number; className?: string }) {
  const [mountedAt] = useState(Date.now);
  const now = useNow(true);
  return (
    <p role="status" data-slot="thread-working" className={cn("flex min-w-0 items-center gap-(--s3) text-(length:--t-meta) text-(--text2)", className)}>
      <Spinner aria-hidden className="shrink-0" />
      <span className="min-w-0 truncate">{label}</span>
      <span aria-hidden className="shrink-0 tabular-nums">{clock(Math.max(0, now - (since ?? mountedAt)))}</span>
    </p>
  );
}

// The polite status line: startup and machine discovery announce through it.
export function Announcement({ className, children }: { className?: string; children: ReactNode }) {
  return <p role="status" className={cn("min-w-0 truncate text-(length:--fs-sm) text-(--fg2)", className)}>{children}</p>;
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
