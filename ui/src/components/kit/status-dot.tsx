import type { ComponentProps } from "react";
import { cn } from "@/lib/utils";

export type MachineState = "running" | "stopped" | "idle" | "restarting" | "offline" | "readonly" | "needsUpdate" | "needsYou";

const words: Record<MachineState, string> = {
  running: "Running",
  stopped: "Stopped",
  idle: "Idle",
  restarting: "Restarting",
  offline: "Offline",
  readonly: "Read-only",
  needsUpdate: "Needs update",
  needsYou: "Needs you",
};

// No dots: a state is a word, bold when it is your move.
export function StatusGlyph({ state, className }: { state: MachineState; className?: string }) {
  return <span className={cn("shrink-0 text-(length:--t-meta) text-(--text2)", state === "needsYou" && "font-bold text-(--signal-text)", className)}>{words[state]}</span>;
}

export function StatusDot({ state, className, ...props }: { state: MachineState } & ComponentProps<"span">) {
  return (
    <span data-slot="status-dot" data-state={state} className={cn("inline-flex min-w-0", className)} {...props}>
      <StatusGlyph state={state} />
    </span>
  );
}
