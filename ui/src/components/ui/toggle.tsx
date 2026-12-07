"use client"

import { Toggle as TogglePrimitive } from "@base-ui/react/toggle"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const toggleVariants = cva(
  "group/toggle inline-flex cursor-default items-center justify-center gap-1 text-(length:--fs) whitespace-nowrap text-(--text2) hover:text-(--text) disabled:pointer-events-none disabled:opacity-40 aria-pressed:font-bold aria-pressed:text-(--text) data-[state=on]:font-bold [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    variants: {
      variant: {
        default: "bg-transparent",
        outline: "border-2 border-transparent aria-pressed:border-(--edge)",
      },
      size: {
        default: "h-(--ctl-h) min-w-(--ctl-h) px-(--s4)",
        sm: "h-(--ctl-h-sm) min-w-(--ctl-h-sm) px-(--s3) text-(length:--fs-sm)",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

function Toggle({
  className,
  variant = "default",
  size = "default",
  ...props
}: TogglePrimitive.Props & VariantProps<typeof toggleVariants>) {
  return (
    <TogglePrimitive
      data-slot="toggle"
      className={cn(toggleVariants({ variant, size, className }))}
      {...props}
    />
  )
}

export { Toggle, toggleVariants }
