import { Button as ButtonPrimitive } from "@base-ui/react/button"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const buttonVariants = cva(
  "inline-flex shrink-0 cursor-default items-center justify-center gap-(--s3) whitespace-nowrap text-(length:--fs) font-semibold outline-none select-none disabled:pointer-events-none disabled:opacity-40 [&_svg]:pointer-events-none [&_svg]:shrink-0",
  {
    variants: {
      variant: {
        default: "border-2 border-(--edge) text-(--text) hover:bg-(--press)",
        primary: "bg-(--text) text-(--bg) hover:opacity-85",
        ghost: "text-(--text) underline-offset-4 hover:bg-(--press) active:bg-(--press)",
        destructive: "border-2 border-(--danger) text-(--danger) hover:bg-(--press)",
      },
      size: {
        default: "h-(--ctl-h) px-(--s6)",
        sm: "h-(--ctl-h-sm) px-(--s4) text-(length:--t-meta)",
        icon: "size-(--ctl-h)",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

function Button({
  className,
  variant = "default",
  size = "default",
  ...props
}: ButtonPrimitive.Props & VariantProps<typeof buttonVariants>) {
  return (
    <ButtonPrimitive
      data-slot="button"
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    />
  )
}

export { Button, buttonVariants }
