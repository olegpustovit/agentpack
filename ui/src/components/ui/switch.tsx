import { Switch as SwitchPrimitive } from "@base-ui/react/switch"
import { cn } from "cn"

// A switch is a word: On or Off. The role and state stay for assistive tech.
function Switch({ className, size = "default", ...props }: SwitchPrimitive.Root.Props & { size?: "sm" | "default" }) {
  return (
    <SwitchPrimitive.Root
      data-slot="switch"
      data-size={size}
      className={cn(
        "group/switch peer inline-flex min-h-(--ctl) min-w-(--ctl) shrink-0 cursor-default items-center justify-end text-(length:--fs) text-(--text2) data-checked:font-bold data-checked:text-(--text) data-disabled:opacity-40",
        className
      )}
      {...props}
    >
      <span aria-hidden className="group-data-checked/switch:hidden">Off</span>
      <span aria-hidden className="hidden group-data-checked/switch:inline">On</span>
    </SwitchPrimitive.Root>
  )
}

export { Switch }
