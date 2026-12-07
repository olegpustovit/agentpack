"use client"

import { Tooltip as TooltipPrimitive } from "@base-ui/react/tooltip"
import { cn } from "cn"

function TooltipProvider({
  delay = 0,
  ...props
}: TooltipPrimitive.Provider.Props) {
  return (
    <TooltipPrimitive.Provider
      data-slot="tooltip-provider"
      delay={delay}
      {...props}
    />
  )
}

function Tooltip({ ...props }: TooltipPrimitive.Root.Props) {
  return <TooltipPrimitive.Root data-slot="tooltip" {...props} />
}

function TooltipTrigger({ ...props }: TooltipPrimitive.Trigger.Props) {
  return <TooltipPrimitive.Trigger data-slot="tooltip-trigger" {...props} />
}

function TooltipContent({
  className,
  side = "top",
  sideOffset = 4,
  align = "center",
  alignOffset = 0,
  children,
  ...props
}: TooltipPrimitive.Popup.Props &
  Pick<
    TooltipPrimitive.Positioner.Props,
    "align" | "alignOffset" | "side" | "sideOffset"
  >) {
  return (
    <TooltipPrimitive.Portal>
      <TooltipPrimitive.Positioner
        align={align}
        alignOffset={alignOffset}
        side={side}
        sideOffset={sideOffset}
        className="isolate z-50"
      >
        <TooltipPrimitive.Popup
          data-slot="tooltip-content"
          className={cn(
            "z-50 inline-flex w-fit max-w-xs origin-(--transform-origin) items-center gap-1.5 bg-foreground px-3 py-1.5 duration-(--dur-1) ease-(--ease) text-(length:--t-meta) text-background has-data-[slot=kbd]:pr-1.5 data-[side=bottom]:[--tw-enter-translate-y:calc(-1*var(--enter-shift))] data-[side=inline-end]:[--tw-enter-translate-x:calc(-1*var(--enter-shift))] data-[side=inline-start]:[--tw-enter-translate-x:var(--enter-shift)] data-[side=left]:[--tw-enter-translate-x:var(--enter-shift)] data-[side=right]:[--tw-enter-translate-x:calc(-1*var(--enter-shift))] data-[side=top]:[--tw-enter-translate-y:var(--enter-shift)] **:data-[slot=kbd]:relative **:data-[slot=kbd]:isolate **:data-[slot=kbd]:z-50 **: data-[state=delayed-open]:animate-in data-[state=delayed-open]:fade-in-0 data-[state=delayed-open]:zoom-in-[var(--enter-scale)] data-open:animate-in data-open:fade-in-0 data-open:zoom-in-[var(--enter-scale)] data-closed:animate-out data-closed:fade-out-0 data-closed:zoom-out-[var(--enter-scale)]",
            className
          )}
          {...props}
        >
          {children}
                  </TooltipPrimitive.Popup>
      </TooltipPrimitive.Positioner>
    </TooltipPrimitive.Portal>
  )
}

export { Tooltip, TooltipTrigger, TooltipContent, TooltipProvider }
