import { useLayoutEffect, useRef, type RefObject } from "react"

const END = 8
// Frames without a size change before a shown thread counts as laid out, and the longest it stays hidden.
const QUIET_FRAMES = 3
const MAX_HIDDEN = 700

/**
 * A thread follows its end until the reader leaves it, as use-stick-to-bottom does: a scroll by hand
 * (wheel, touch, keys, the scrollbar) or a jump up while the content did not shrink (a link, Find).
 * Layout that shrinks, remeasures or clamps the offset never counts as leaving, which is what used to
 * strand chats above their last message.
 *
 * Whenever the thread is shown (first mount, a warm chat revealed again, the log arriving), it is
 * marked data-settling (invisible) until its size has been still for a few frames, pinned to the end,
 * then marked data-arrive so CSS fades it in once. Nothing moves while it is visible and unsettled.
 */
export function useStickToBottom(scrollRef: RefObject<HTMLElement | null>, contentRef: RefObject<HTMLElement | null>, ready: boolean) {
  const stickRef = useRef(true)
  const readyRef = useRef(ready)
  const settleRef = useRef<() => void>(() => {})
  useLayoutEffect(() => {
    const el = scrollRef.current
    const content = contentRef.current
    if (!el || !content) return
    const atEnd = () => el.scrollHeight - el.scrollTop - el.clientHeight < END
    const toEnd = () => { el.scrollTop = el.scrollHeight }
    // A scroll the reader is driving: a gesture just now, or a touch or scrollbar drag still held.
    let handAt = -Infinity
    let held = false
    let touchY = 0
    const hand = () => { handAt = performance.now() }
    const byHand = () => held || performance.now() - handAt < 250
    const onWheel = (event: WheelEvent) => { if (event.deltaY < 0) hand() }
    const onTouchStart = (event: TouchEvent) => { held = true; touchY = event.touches[0]?.clientY ?? 0 }
    const onTouchMove = (event: TouchEvent) => { if ((event.touches[0]?.clientY ?? 0) > touchY) hand() }
    const onTouchEnd = () => { held = false; hand() }
    const onKey = (event: KeyboardEvent) => {
      if (["ArrowUp", "PageUp", "Home"].includes(event.key) || (event.key === " " && event.shiftKey)) hand()
    }
    // The scrollbar is the scroller itself under the pointer; anything inside is content.
    const onPointerDown = (event: PointerEvent) => { if (event.target === el) held = true }
    const onPointerUp = () => { if (held) { held = false; hand() } }
    // The offset and height last seen, so a move up can be told apart from content shrinking under it.
    let lastTop = el.scrollTop
    let lastHeight = el.scrollHeight
    const seen = () => { lastTop = el.scrollTop; lastHeight = el.scrollHeight }
    const onScroll = () => {
      if (el.clientHeight === 0) return // hidden by Activity: the browser zeroed the offset, not the reader
      if (atEnd()) stickRef.current = true
      else if (byHand()) { stickRef.current = false; hand() } // momentum after a flick is still the reader
      else if (el.scrollTop < lastTop && el.scrollHeight >= lastHeight) stickRef.current = false
      seen()
    }

    let changedAt = 0
    let shownAt = 0
    let frame = 0
    const settling = () => el.dataset.settling !== undefined
    const reveal = () => {
      frame = 0
      if (stickRef.current) toEnd()
      seen()
      delete el.dataset.settling
      el.dataset.arrive = ""
    }
    const watch = () => {
      frame = requestAnimationFrame(() => {
        const quiet = performance.now() - changedAt > QUIET_FRAMES * 16
        if ((readyRef.current && quiet) || performance.now() - shownAt > MAX_HIDDEN) reveal()
        else watch()
      })
    }
    const settle = () => {
      if (el.clientHeight === 0) return
      cancelAnimationFrame(frame)
      delete el.dataset.arrive
      el.dataset.settling = ""
      shownAt = changedAt = performance.now()
      if (stickRef.current) toEnd()
      watch()
    }
    settleRef.current = settle
    let hidden = true
    const observer = new ResizeObserver(() => {
      if (el.clientHeight === 0) {
        hidden = true
        return
      }
      if (hidden) {
        hidden = false
        settle()
      }
      changedAt = performance.now()
      if (stickRef.current) toEnd()
      seen()
    })
    const onAnimationEnd = (event: AnimationEvent) => { if (event.target === content) delete el.dataset.arrive }
    observer.observe(el)
    observer.observe(content)
    el.addEventListener("scroll", onScroll, { passive: true })
    el.addEventListener("wheel", onWheel, { passive: true })
    el.addEventListener("touchstart", onTouchStart, { passive: true })
    el.addEventListener("touchmove", onTouchMove, { passive: true })
    el.addEventListener("touchend", onTouchEnd, { passive: true })
    el.addEventListener("keydown", onKey)
    el.addEventListener("pointerdown", onPointerDown)
    el.addEventListener("animationend", onAnimationEnd)
    addEventListener("pointerup", onPointerUp)
    return () => {
      cancelAnimationFrame(frame)
      if (settling()) delete el.dataset.settling
      observer.disconnect()
      el.removeEventListener("scroll", onScroll)
      el.removeEventListener("wheel", onWheel)
      el.removeEventListener("touchstart", onTouchStart)
      el.removeEventListener("touchmove", onTouchMove)
      el.removeEventListener("touchend", onTouchEnd)
      el.removeEventListener("keydown", onKey)
      el.removeEventListener("pointerdown", onPointerDown)
      el.removeEventListener("animationend", onAnimationEnd)
      removeEventListener("pointerup", onPointerUp)
    }
  }, [scrollRef, contentRef])
  // The log landing after a loading state is a new arrival: settle it again before it shows.
  useLayoutEffect(() => {
    const was = readyRef.current
    readyRef.current = ready
    if (ready && !was) settleRef.current()
  }, [ready])
  return stickRef
}
