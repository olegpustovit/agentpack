import { createFileRoute } from "@tanstack/react-router"
import { MotionPage } from "@/features/motion/motion-page"

export const Route = createFileRoute("/_app/motion")({ component: MotionPage })
