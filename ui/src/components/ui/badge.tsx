import { mergeProps } from "@base-ui/react/merge-props"
import { useRender } from "@base-ui/react/use-render"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const badgeVariants = cva("inline-flex w-fit shrink-0 items-center gap-1 text-(length:--t-meta) whitespace-nowrap", {
  variants: {
    variant: {
      default: "font-bold",
      secondary: "text-(--text2)",
      destructive: "font-bold text-(--danger)",
      outline: "text-(--text2)",
      ghost: "text-(--text2)",
      link: "underline underline-offset-4",
    },
  },
  defaultVariants: { variant: "default" },
})

function Badge({
  className,
  variant = "default",
  render,
  ...props
}: useRender.ComponentProps<"span"> & VariantProps<typeof badgeVariants>) {
  return useRender({
    defaultTagName: "span",
    props: mergeProps<"span">(
      {
        className: cn(badgeVariants({ variant }), className),
      },
      props
    ),
    render,
    state: {
      slot: "badge",
      variant,
    },
  })
}

export { Badge, badgeVariants }
