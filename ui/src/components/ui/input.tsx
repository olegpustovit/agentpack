import * as React from "react"
import { Input as InputPrimitive } from "@base-ui/react/input"
import { cn } from "cn"

function Input({ className, type, ...props }: React.ComponentProps<"input">) {
  return (
    <InputPrimitive
      type={type}
      data-slot="input"
      className={cn(
        "h-(--ctl-h) w-full min-w-0 border-2 border-transparent bg-(--surface) px-(--s5) text-(length:--fs) outline-none file:border-0 file:bg-transparent placeholder:text-(--text2) focus-visible:border-(--edge) focus-visible:outline-none disabled:pointer-events-none disabled:opacity-40 aria-invalid:border-(--danger)",
        className
      )}
      {...props}
    />
  )
}

export { Input }
