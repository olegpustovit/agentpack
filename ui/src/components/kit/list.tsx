import { useEffect, useRef, useState, type ComponentProps, type ReactElement, type ReactNode, type KeyboardEvent } from "react";
import { useRender } from "@base-ui/react/use-render";
import { Input } from "@/components/ui/input";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { cn } from "@/lib/utils";

// Roving tabindex: exactly one row is a tab stop. Rows carry no tabIndex prop,
// so React never fights the DOM-managed value between renders.
export function SourceList({ className, onKeyDown, ...props }: ComponentProps<"nav">) {
  const ref = useRef<HTMLElement>(null);

  useEffect(() => {
    const rows = rowsOf(ref.current);
    if (rows.length === 0) return;
    const active = rows.find((row) => row.dataset.selected !== undefined) ?? rows[0];
    rows.forEach((row) => {
      row.tabIndex = row === active ? 0 : -1;
    });
  });

  function handleKeyDown(event: KeyboardEvent<HTMLElement>) {
    onKeyDown?.(event);
    if (event.defaultPrevented || (event.target as HTMLElement).closest('[data-slot="source-list"]') !== event.currentTarget) return;
    const rows = rowsOf(event.currentTarget);
    if (rows.length === 0) return;
    const current = rows.indexOf(document.activeElement as HTMLElement);
    let next: number;
    switch (event.key) {
      case "ArrowDown":
        next = Math.min(current + 1, rows.length - 1);
        break;
      case "ArrowUp":
        next = Math.max(current - 1, 0);
        break;
      case "Home":
        next = 0;
        break;
      case "End":
        next = rows.length - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    rows.forEach((row, index) => {
      row.tabIndex = index === next ? 0 : -1;
    });
    rows[next]?.focus();
  }

  return (
    <nav
      ref={ref}
      data-slot="source-list"
      className={cn("group/list flex min-h-0 flex-col overflow-y-auto pb-(--s2)", className)}
      onKeyDown={handleKeyDown}
      {...props}
    />
  );
}

function rowsOf(root: HTMLElement | null): HTMLElement[] {
  return root ? Array.from(root.querySelectorAll<HTMLElement>("[data-source-row]")).filter((row) => row.closest('[data-slot="source-list"]') === root) : [];
}

// Selected rows are gray while the list is unfocused and accent when focus is inside it.
export function SourceRow({
  className,
  render,
  selected = false,
  ...props
}: ComponentProps<"button"> & { render?: ReactElement; selected?: boolean }) {
  return useRender({
    defaultTagName: "button",
    render,
    props: {
      "data-slot": "source-row",
      "data-source-row": "",
      "data-selected": selected ? "true" : undefined,
      "aria-current": selected ? "true" : undefined,
      className: cn(
        "group/row relative flex min-h-(--row-h) w-full min-w-0 items-center gap-(--s4) px-(--margin) text-left text-(length:--fs) text-(--text) hover:bg-(--press)",
        "data-selected:font-semibold data-selected:before:absolute data-selected:before:inset-y-0 data-selected:before:left-0 data-selected:before:w-[3px] data-selected:before:bg-(--text)",
        className,
      ),
      ...props,
    },
  });
}

export function GroupHeader({ className, ...props }: ComponentProps<"div">) {
  return (
    <div
      data-slot="group-header"
      className={cn(
        "flex min-h-(--head-h) min-w-0 items-center gap-(--s3) px-(--margin) text-(length:--t-meta) font-semibold text-(--text2)",
        className,
      )}
      {...props}
    />
  );
}

export function SegmentedControl({ className, ...props }: ComponentProps<typeof ToggleGroup>) {
  return <ToggleGroup data-slot="segmented-control" spacing={1} className={cn("gap-(--s6)", className)} {...props} />;
}

// A word among words; the current one is bold.
export function SegmentedControlItem({ className, ...props }: ComponentProps<typeof ToggleGroupItem>) {
  return <ToggleGroupItem className={cn("h-(--ctl-h) min-w-(--ctl) px-0 hover:bg-transparent aria-pressed:bg-transparent", className)} {...props} />;
}

export function SearchField({ className, ...props }: ComponentProps<"input">) {
  const ref = useRef<HTMLInputElement>(null);

  useEffect(() => {
    function focusOnShortcut(event: globalThis.KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
        event.preventDefault();
        ref.current?.focus();
        ref.current?.select();
      }
    }
    window.addEventListener("keydown", focusOnShortcut);
    return () => window.removeEventListener("keydown", focusOnShortcut);
  }, []);

  return (
    <div className="relative min-w-0 flex-1">
      <Input
        type="search"
        className={cn(className)}
        {...props}
        ref={ref}
      />
    </div>
  );
}

// Truncated text scrolls once on hover or focus to show its end. Measured on demand, never observed.
// Listeners sit on the row or fold button: the label stays pointer-events-none for Safari.
export function Marquee({ children, className }: { children: ReactNode; className?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [scrolling, setScrolling] = useState(false);

  useEffect(() => {
    const box = ref.current;
    if (!box) return;
    const host = box.closest<HTMLElement>("[data-source-row], [data-ui='heading.fold'], [data-slot='group-header']") ?? box.parentElement;
    if (!host) return;
    const start = () => {
      const shift = Math.max(0, box.scrollWidth - box.clientWidth);
      box.style.setProperty("--shift", `${shift}px`);
      box.style.setProperty("--t", `${Math.max(1.2, shift / 40)}s`);
      setScrolling(true);
    };
    const stop = () => setScrolling(false);
    host.addEventListener("pointerenter", start);
    host.addEventListener("pointerleave", stop);
    host.addEventListener("focus", start);
    host.addEventListener("blur", stop);
    return () => {
      host.removeEventListener("pointerenter", start);
      host.removeEventListener("pointerleave", stop);
      host.removeEventListener("focus", start);
      host.removeEventListener("blur", stop);
    };
  }, []);

  return (
    <span
      ref={ref}
      data-slot="marquee"
      data-scrolling={scrolling || undefined}
      className={cn("min-w-0", className)}
    >
      <span>{children}</span>
    </span>
  );
}
