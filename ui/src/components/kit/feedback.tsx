import { type ComponentProps, type ReactNode } from "react";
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

// No skeleton bars: a 2px line, only once a wait passes 400ms.
export function RowSkeleton({ className }: { lines?: 1 | 2; className?: string }) {
  return <div aria-hidden className={cn("progress-line", className)} />;
}

export function Spinner({ className, ...props }: ComponentProps<"span">) {
  return (
    <span role="status" aria-label="Loading" className={cn("inline-block w-6", className)} {...props}>
      <span aria-hidden className="progress-line" />
    </span>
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
