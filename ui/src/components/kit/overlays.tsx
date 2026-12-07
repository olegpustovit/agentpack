import { useRef, type ComponentProps, type KeyboardEvent, type ReactNode } from "react";
import { Ellipsis } from "lucide-react";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuCheckboxItem,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";
import { Kbd } from "@/components/kit/feedback";

// Sheet drops from the toolbar. Phone turns it into a bottom sheet.
export const Sheet = Dialog;

const tabCandidates = "a[href],button,input:not([type=hidden]),select,textarea,summary,[tabindex],[contenteditable]";
const modalPopup = '[data-slot="dialog-content"][data-open],[data-slot="alert-dialog-content"][data-open]';

function moveDialogFocus(dialog: HTMLElement, backwards: boolean) {
  const tabbable = [...dialog.querySelectorAll<HTMLElement>(tabCandidates)].filter((element) =>
    element.tabIndex >= 0 && !element.matches(":disabled") && !element.closest("[hidden],[inert],[aria-hidden=true]") &&
    element.getClientRects().length > 0 && getComputedStyle(element).visibility === "visible",
  );
  const active = dialog.ownerDocument.activeElement;
  const current = tabbable.findIndex((element) => element === active);
  const next = backwards
    ? current > 0 ? tabbable[current - 1] : tabbable.at(-1)
    : tabbable[current + 1] ?? tabbable[0];
  (next ?? dialog).focus();
}

// Base UI schedules initial focus for the next frame. Keep the very first Tab inside too.
function guardOpeningTab(dialog: HTMLDivElement | null) {
  if (!dialog) return;
  const owner = dialog.ownerDocument;
  const onKeyDown = (event: globalThis.KeyboardEvent) => {
    if (event.key !== "Tab" || event.defaultPrevented || dialog.contains(owner.activeElement)) return;
    if (owner.activeElement?.closest('[role="menu"],[role="listbox"]')) return;
    if ([...owner.querySelectorAll(modalPopup)].at(-1) !== dialog) return;
    event.preventDefault();
    moveDialogFocus(dialog, event.shiftKey);
  };
  owner.addEventListener("keydown", onKeyDown, true);
  return () => owner.removeEventListener("keydown", onKeyDown, true);
}

function wrapDialogTab(event: KeyboardEvent<HTMLElement>) {
  const dialog = event.currentTarget;
  if (event.key === "Tab" && !event.defaultPrevented && dialog.contains(event.target as Node) &&
    (event.target as Element).closest('[role="dialog"],[role="alertdialog"]') === dialog) {
    event.preventDefault();
    moveDialogFocus(dialog, event.shiftKey);
  }
}

export function SheetContent({ className, children, onKeyDown, ...props }: ComponentProps<typeof DialogContent>) {
  return (
    <DialogContent
      showCloseButton={false}
      ref={guardOpeningTab}
      onKeyDown={(event) => {
        onKeyDown?.(event);
        wrapDialogTab(event);
      }}
      className={cn(
        "duration-(--dur-2) ease-(--ease) [--dialog-scale:1] [--dialog-enter-y:calc(-1*var(--enter-shift))] max-[760px]:[--dialog-enter-y:100%] max-[760px]:data-closed:slide-out-to-bottom-full top-[12vh] w-130 max-w-[calc(100vw-var(--s6)*2)] sm:max-w-[calc(100vw-var(--s6)*2)] max-h-[76dvh] overflow-y-auto translate-y-0 grid-cols-[minmax(0,1fr)] gap-(--dlg-gap) bg-(--bg) p-(--dlg-pad) shadow-(--e-sheet) ring-0 max-[760px]:top-auto max-[760px]:bottom-0 max-[760px]:left-0 max-[760px]:w-full max-[760px]:max-w-none max-[760px]:max-h-[calc(100dvh-var(--safe-t)-var(--s4))] max-[760px]:translate-x-0 max-[760px]:translate-y-0 max-[760px]:pb-[calc(var(--dlg-pad)+var(--safe-b))]",
        className,
      )}
      {...props}
    >
      {children}
    </DialogContent>
  );
}

export function SheetTitle({ className, ...props }: ComponentProps<typeof DialogTitle>) {
  return <DialogTitle className={cn("text-(length:--t-head) leading-tight font-semibold tracking-[-.02em]", className)} {...props} />;
}

export function SheetDescription({ className, ...props }: ComponentProps<typeof DialogDescription>) {
  return <DialogDescription className={cn("text-(length:--fs-sm) text-(--fg2)", className)} {...props} />;
}

// Cancel first, primary action bottom-right. No close ✕.
// Pinned: the footer stays on the sheet's bottom edge while the body scrolls. Sheets with their own footer bar pass pinned={false}.
export function SheetActions({ cancelLabel = "Cancel", status, pinned = true, children }: { cancelLabel?: string; status?: ReactNode; pinned?: boolean; children: ReactNode }) {
  return (
    <DialogFooter data-slot="sheet-actions" className={cn("mt-(--s2) gap-(--s3) sm:justify-end [&_[data-slot=button]]:min-w-20 max-[760px]:flex-col max-[760px]:[&_[data-slot=button]]:h-(--ctl)", pinned && "sticky bottom-[calc(-1*var(--dlg-pad))] z-10 -mx-(--dlg-pad) -mb-(--dlg-pad) bg-(--raised) px-(--dlg-pad) py-(--s6) max-[760px]:bottom-[calc(-1*(var(--dlg-pad)+var(--safe-b)))] max-[760px]:-mb-[calc(var(--dlg-pad)+var(--safe-b))] max-[760px]:pb-[calc(var(--s6)+var(--safe-b))]")}>
      {status && <span className="me-auto min-w-0 truncate text-(length:--fs-sm) text-(--fg2) max-[760px]:order-last max-[760px]:text-center" aria-live="polite">{status}</span>}
      <DialogClose render={<Button variant="default">{cancelLabel}</Button>} />
      {children}
    </DialogFooter>
  );
}

export const ConfirmAlert = AlertDialog;

// Centered, 300 px. Cancel precedes the destructive action in both layouts.
export function ConfirmAlertContent({
  title,
  description,
  destructiveLabel,
  destructive = true,
  onConfirm,
  cancelLabel = "Cancel",
}: {
  title: string;
  description: ReactNode;
  destructiveLabel: string;
  destructive?: boolean;
  onConfirm: () => void;
  cancelLabel?: string;
}) {
  const cancelRef = useRef<HTMLButtonElement>(null);
  return (
    <AlertDialogContent className="w-110 max-w-[calc(100vw-var(--s6)*2)] gap-(--s3) bg-(--raised) p-(--dlg-pad) shadow-(--e-sheet) ring-0" ref={guardOpeningTab} initialFocus={cancelRef} onKeyDown={wrapDialogTab}>
      <AlertDialogTitle className="line-clamp-2 text-(length:--t-head) leading-tight font-semibold tracking-[-.02em]">{title}</AlertDialogTitle>
      <AlertDialogDescription className="text-(length:--fs) text-pretty text-(--fg2)">{description}</AlertDialogDescription>
      <AlertDialogFooter className="mt-(--s5) flex flex-row flex-wrap justify-end gap-(--s5) [&_button]:h-(--ctl)">
        <AlertDialogCancel ref={cancelRef} >
          {cancelLabel}
        </AlertDialogCancel>
        <Button variant={destructive ? "destructive" : "primary"} onClick={onConfirm} className={cn(destructive && "bg-(--danger) text-(--bg) hover:bg-(--danger)")}>
          {destructiveLabel}
        </Button>
      </AlertDialogFooter>
    </AlertDialogContent>
  );
}

export const Menu = DropdownMenu;
export const MenuTrigger = DropdownMenuTrigger;

// A menu is the page with a 2px edge. Rows are words; the highlighted one is inked.
export const menuSurface = "w-max max-w-[min(90vw,32rem)] min-w-48 bg-(--bg) p-(--s1) text-(length:--fs) text-(--text) shadow-(--e-pop) ring-0";

export const menuRow =
  "h-auto min-h-(--ctl-h) gap-(--s4) px-(--s5) py-0 text-(length:--fs) focus:bg-(--text) focus:text-(--bg) focus:**:text-(--bg) data-disabled:opacity-40 data-[danger=true]:text-(--danger) data-[danger=true]:focus:bg-(--danger) data-[danger=true]:focus:text-(--bg)";

export function MenuContent({ className, ...props }: ComponentProps<typeof DropdownMenuContent>) {
  return <DropdownMenuContent className={cn(menuSurface, className)} {...props} />;
}

// Label and shortcut. `icon` is accepted and ignored: no icon next to a word.
export function MenuItem({
  icon: _icon,
  shortcut,
  danger,
  children,
  className,
  ...props
}: ComponentProps<typeof DropdownMenuItem> & { icon?: ReactNode; shortcut?: string; danger?: boolean }) {
  return (
    <DropdownMenuItem data-danger={danger} className={cn(menuRow, className)} {...props}>
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {shortcut && <Kbd className="ml-(--s6) font-(family-name:--font)">{shortcut}</Kbd>}
    </DropdownMenuItem>
  );
}

// Base UI leaves a context menu's focus on its list; focus the first enabled item once it opens.
export function RowContextMenu(props: ComponentProps<typeof ContextMenu>) {
  return (
    <ContextMenu
      onOpenChangeComplete={(open) => {
        if (open) document.querySelector<HTMLElement>('[data-slot="context-menu-content"] [role="menuitem"]:not([aria-disabled="true"])')?.focus();
      }}
      {...props}
    />
  );
}

export const RowContextMenuTrigger = ContextMenuTrigger;

export function RowContextMenuContent({ className, ...props }: ComponentProps<typeof ContextMenuContent>) {
  return (
    <ContextMenuContent className={cn(menuSurface, className)} {...props} />
  );
}

export function RowContextMenuItem({
  icon: _icon,
  shortcut,
  children,
  className,
  ...props
}: ComponentProps<typeof ContextMenuItem> & { icon?: ReactNode; shortcut?: string }) {
  return (
    <ContextMenuItem className={cn(menuRow, className)} {...props}>
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {shortcut && <Kbd className="ml-(--s6) font-(family-name:--font)">{shortcut}</Kbd>}
    </ContextMenuItem>
  );
}

// A toggle row; the check sits at the trailing edge and the menu stays open when it flips.
export function RowContextMenuCheckboxItem({ className, ...props }: ComponentProps<typeof ContextMenuCheckboxItem>) {
  return <ContextMenuCheckboxItem className={cn(menuRow, "pr-8", className)} {...props} />;
}

// Row ⋯ affordance: visible on hover or selection (parent row sets group/row).
export function RowMoreButton({ className, ...props }: ComponentProps<typeof Button>) {
  return (
    <Button
      variant="ghost"
      size="icon"
      aria-label="More actions"
      className={cn("size-(--head-h) opacity-0 group-hover/row:opacity-100 group-data-selected/row:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100", className)}
      {...props}
    >
      <Ellipsis className="size-(--fs)" />
    </Button>
  );
}
