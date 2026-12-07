import type { ComponentProps } from "react";
import { TooltipProvider } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

export function AppWindow({ className, ...props }: ComponentProps<"div">) {
  return (
    <TooltipProvider delay={700}>
      <div
        data-slot="app-window"
        className={cn("grid h-dvh grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)] overflow-hidden bg-(--bg) text-(length:--fs) text-(--text)", className)}
        {...props}
      />
    </TooltipProvider>
  );
}
