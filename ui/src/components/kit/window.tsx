import { useEffect, useRef, type ComponentProps } from "react";
import { TooltipProvider } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

export function AppWindow({ className, ...props }: ComponentProps<"div">) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => healStandaloneViewport(ref), []);
  return (
    <TooltipProvider delay={700}>
      <div
        ref={ref}
        data-slot="app-window"
        className={cn("grid h-dvh grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)] overflow-hidden bg-(--bg) text-(length:--fs) text-(--text)", className)}
        {...props}
      />
    </TooltipProvider>
  );
}

// An installed iOS app keeps 100dvh short by about the keyboard's height after the keyboard
// closes (WebKit), leaving a blank band under the composer. Hiding and showing the full-height
// window once makes WebKit measure the viewport again; scroll positions are put back.
function healStandaloneViewport(ref: { current: HTMLElement | null }) {
  if (!matchMedia("(display-mode: standalone)").matches) return;
  const editing = () => Boolean(document.activeElement?.matches("input, textarea, [contenteditable=true]"));
  let tallest = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const measure = () => { if (!editing()) tallest = Math.max(tallest, innerHeight); };
  const turn = () => { tallest = 0; clearTimeout(timer); timer = setTimeout(measure, 300); };
  const heal = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const el = ref.current;
      if (!el || editing() || tallest - innerHeight <= 4) return;
      const kept = [...el.querySelectorAll<HTMLElement>("*")].filter((node) => node.scrollTop > 0).map((node) => [node, node.scrollTop] as const);
      el.style.display = "none";
      void el.offsetHeight;
      el.style.display = "";
      for (const [node, top] of kept) node.scrollTop = top;
    }, 150);
  };
  measure();
  addEventListener("resize", measure);
  document.addEventListener("focusout", heal);
  screen.orientation?.addEventListener("change", turn);
  return () => {
    clearTimeout(timer);
    removeEventListener("resize", measure);
    document.removeEventListener("focusout", heal);
    screen.orientation?.removeEventListener("change", turn);
  };
}
