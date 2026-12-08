// The Linecast moves CSS cannot express (DESIGN.md "Motion"). Everything else is motion.css.
const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches
const phone = () => matchMedia("(max-width: 760px)").matches

const tokens = new Map<string, string>()
function token(name: string) {
  let value = tokens.get(name)
  if (!value) tokens.set(name, value = getComputedStyle(document.documentElement).getPropertyValue(name).trim())
  return value
}

function timing(duration: string, easing = "--spring", delay = 0): KeyframeAnimationOptions {
  const value = token(duration)
  // The minifier may write 320ms as .32s.
  return { duration: parseFloat(value) * (value.endsWith("ms") ? 1 : 1000), easing: token(easing), delay, fill: "backwards" }
}

const feed = (node: Element, from: string, delay: number) =>
  node.animate([{ opacity: 0, translate: from }, { opacity: 1, translate: "0 0" }], timing("--dur-3", "--spring", delay))

function fly(node: HTMLElement, from: string, easing = "--spring", duration = "--dur-3") {
  node.dataset.flight = ""
  const land = () => { if (!node.getAnimations().length) delete node.dataset.flight }
  node.animate([{ translate: from }, { translate: "0 0" }], timing(duration, easing)).finished.then(land, land)
}

/** A copy of what is about to be removed leaves on its own, so nothing waits for it. Call before removal. */
export function leave(node: HTMLElement | null, to = "0 0", duration = "--dur-1", layer = "40;background:var(--bg)") {
  if (!node || still()) return
  const box = node.getBoundingClientRect()
  if (!box.width) return
  const ghost = node.cloneNode(true) as HTMLElement
  const copies = [ghost, ...ghost.querySelectorAll<HTMLElement>("*")]
  const scrolled = [node, ...node.querySelectorAll<HTMLElement>("*")].map((element) => element.scrollTop)
  // The copy must not answer to anything the app or a test looks for.
  for (const copy of copies) for (const name of ["id", "data-row-key", "data-slot", "data-motion", "aria-label", "role"]) copy.removeAttribute(name)
  for (const frame of ghost.querySelectorAll("iframe")) frame.remove()
  ghost.dataset.ghost = ""
  ghost.inert = true
  ghost.setAttribute("aria-hidden", "true")
  ghost.style.cssText += `;position:fixed;margin:0;left:${box.left}px;top:${box.top}px;width:${box.width}px;height:${box.height}px;overflow:hidden;pointer-events:none;z-index:${layer}`
  document.body.append(ghost)
  copies.forEach((copy, index) => { if (scrolled[index]) copy.scrollTop = scrolled[index] })
  const remove = () => ghost.remove()
  ghost.animate([{ opacity: 1, translate: "0 0" }, { opacity: 0, translate: to }], { ...timing(duration, "--ease-out"), fill: "forwards" }).finished.then(remove, remove)
}

/**
 * A list sets its rows in, slides them to new places, and wipes the lime bar of a row that starts
 * needing you. Call from a layout effect: the cleanup sends a copy of the old list off.
 */
export function flipList(root: HTMLElement | null, selector = "[data-row-key]") {
  if (!root) return
  const key = (row: HTMLElement) => row.dataset.rowKey ?? row.getAttribute("href") ?? ""
  const bar = (row: HTMLElement) => (row.closest(".group\\/row") ?? row.parentElement)?.querySelector<HTMLElement>("[data-motion=needs]")
  // Rects, not offsetTop: rows sit in positioned wrappers. A move still in flight is subtracted out.
  const topOf = (row: HTMLElement) => {
    const flight = parseFloat(getComputedStyle(row).translate.split(" ")[1] ?? "0") || 0
    return row.getBoundingClientRect().top - flight - root.getBoundingClientRect().top + root.scrollTop
  }
  const measure = () => new Map(Array.from(root.querySelectorAll<HTMLElement>(selector), (row) => [key(row), { row, top: topOf(row), needs: Boolean(bar(row)) }]))
  // Off-screen rows cost nothing: a 200-row list animates one screen of them.
  const onScreen = (top: number) => top - root.scrollTop <= root.clientHeight
  // The first row starts at once: an outgoing copy is opaque paper fading over it, so the two never print together.
  const enter = (row: HTMLElement, index: number) => feed(row, "calc(-1 * var(--shift-l)) 0", Math.min(index, 8) * 24)
  let places = measure()
  if (!still()) [...places.values()].filter(({ top }) => onScreen(top)).forEach(({ row }, index) => enter(row, index))
  const observer = new MutationObserver((records) => {
    if (!records.some((record) => record.type === "attributes" || [...record.addedNodes, ...record.removedNodes].some((node) => node instanceof Element))) return
    const before = places
    places = measure()
    if (still()) return
    let entering = 0
    for (const [id, { row, top, needs }] of places) {
      if (!onScreen(top)) continue
      const was = before.get(id)
      if (!was) {
        enter(row, entering++)
        continue
      }
      if (was.top !== top) fly(row, `0 ${was.top - top}px`)
      if (needs && !was.needs) bar(row)?.animate([{ translate: "-100% 0" }, { translate: "0 0" }], timing("--dur-3", "--ease"))
    }
  })
  observer.observe(root, { childList: true, subtree: true, attributeFilter: ["data-motion"] })
  return () => {
    observer.disconnect()
    // On a phone the old list lies under the page pushed over it.
    if (phone()) leave(root, "calc(-1 * var(--shift-l)) 0", "--dur-1", "0")
    else leave(root, "0 0", "--dur-1", "40")
  }
}

const visible = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector)).find((node) => node.getClientRects().length > 0)

/** A chat shown: its last three visible items land one after another, the newest last. */
function cast(pane: HTMLElement) {
  const run = () => {
    const box = pane.getBoundingClientRect()
    const items = Array.from(pane.querySelectorAll(".thread-item")).filter((item) => {
      const rect = item.getBoundingClientRect()
      return rect.height > 0 && rect.bottom > box.top && rect.top < box.bottom
    }).slice(-3)
    items.forEach((item, index) => feed(item, "0 var(--shift-xl)", index * 36))
    return items.length > 0
  }
  if (run()) return
  // The log is still loading: cast it when it lands, unless that takes long enough to be a different moment.
  const observer = new MutationObserver(() => { if (run()) observer.disconnect() })
  observer.observe(pane, { childList: true, subtree: true })
  setTimeout(() => observer.disconnect(), 1500)
}

/** The 3 px selection mark travels from the old System section to the chosen one. */
function slideMark(link: HTMLElement) {
  const current = link.parentElement?.querySelector<HTMLElement>("[aria-current]")
  if (!current || current === link) return
  const from = current.getBoundingClientRect()
  const to = link.getBoundingClientRect()
  const across = from.top === to.top
  const mark = document.createElement("div")
  mark.setAttribute("aria-hidden", "true")
  mark.style.cssText = `position:fixed;pointer-events:none;z-index:40;background:var(--text);transform-origin:left;left:${from.left}px;` +
    (across ? `top:${from.bottom - 3}px;width:${from.width}px;height:3px` : `top:${from.top}px;width:3px;height:${from.height}px`)
  document.body.append(mark)
  const options = timing("--dur-3")
  link.animate([{ borderColor: "transparent" }, { borderColor: "transparent" }], options.duration as number)
  const remove = () => mark.remove()
  mark.animate([{ translate: "0 0", scale: "1 1" }, { translate: `${to.left - from.left}px ${to.top - from.top}px`, scale: across ? `${to.width / from.width} 1` : "1 1" }],
    { ...options, fill: "forwards" }).finished.then(remove, remove)
}

/** A group closes as it opened: the body wipes up, then it shuts. A second click keeps it open. */
function wipeClosed(details: HTMLDetailsElement) {
  const body = Array.from(details.children).filter((child) => child.tagName !== "SUMMARY")
  const closing = body.flatMap((child) => child.getAnimations().filter((animation) => animation.id === "close"))
  if (closing.length) return closing.forEach((animation) => animation.cancel())
  const wipes = body.map((child) => child.animate([{ opacity: 1, clipPath: "inset(0)" }, { opacity: 0, clipPath: "inset(0 0 100% 0)" }],
    { ...timing("--dur-1", "--ease-out"), fill: "forwards", id: "close" }))
  void Promise.all(wipes.map((wipe) => wipe.finished)).then(() => {
    details.open = false
    for (const wipe of wipes) wipe.cancel()
  }, () => {})
}

// Arrivals that happen once; shown again, they hold still.
const live = "[data-slot=permission-card], [data-slot=elicitation-card], [data-motion=transcript] [data-slot=thread-working]"
const once = `.thread-enter, .tool-enter, .thread-enter .md>div, ${live}`
// Within this long after a page is shown, what it holds was already there: it is shown, not arriving.
const settle = 1500

/** A sent message lifts up from the composer; a chat's header sets in place (titles never fly from the list). */
export function installMotion() {
  // Sends that have lifted, and the echoes still owed to them: neither may move twice.
  const lifted = new Set<string>()
  const echoes: string[] = []
  // When a page was last opened and when the person last clicked anything; the page load counts as both.
  let shown = 0
  let clicked = -Infinity
  addEventListener("popstate", (event) => { shown = event.timeStamp })
  document.addEventListener("click", (event) => {
    const target = event.target as Element
    clicked = event.timeStamp
    if (target.closest?.("a[href],[data-row-key]")) shown = event.timeStamp
    const details = target.closest?.("summary")?.parentElement as HTMLDetailsElement | null | undefined
    if (details && !still()) {
      if (details.open) {
        event.preventDefault()
        wipeClosed(details)
      } else details.dataset.unfold = ""
    }
    const section = target.closest?.<HTMLElement>("nav[aria-label=System] a")
    if (section && !still()) slideMark(section)
  }, true)
  document.addEventListener("animationend", (event) => {
    const node = event.target as HTMLElement
    if (node.matches?.(once)) node.dataset.landed = ""
    if (event.animationName === "m-unfold") delete node.parentElement?.dataset.unfold
  })
  document.addEventListener("animationstart", (event) => {
    const node = event.target as HTMLElement
    if (still() || !node.matches) return
    // A live card or Working line already there when its chat opens, or a detail not opened by hand, holds still.
    if ((node.matches(live) && event.timeStamp - shown < settle) || (node.matches(".set-detail") && (event.timeStamp - clicked > settle || event.timeStamp - shown < settle))) {
      for (const animation of node.getAnimations()) animation.finish()
      return
    }
    if (node.matches("[data-motion=transcript]")) {
      cast(node)
    } else if (node.matches(".thread-enter[data-motion=send]")) {
      const id = node.dataset.send
      const text = node.textContent ?? ""
      const echo = echoes.indexOf(text)
      if (id ? lifted.has(id) : echo >= 0) {
        if (!id) echoes.splice(echo, 1)
        for (const animation of node.getAnimations({ subtree: true })) animation.finish()
        return
      }
      if (!id) return
      lifted.add(id)
      echoes.push(text)
      const composer = visible("[data-slot=composer-controls]")?.parentElement
      if (!composer) return
      const distance = composer.getBoundingClientRect().top - node.getBoundingClientRect().top
      // A spring's overshoot reads as wobble over a long travel.
      if (distance <= 0) return
      node.animate([{ translate: `0 ${distance}px` }, { translate: "0 0" }], timing("--dur-4", distance > 120 ? "--ease" : "--spring"))
      // The turn's Working line sits in the message's path: it waits until the message has passed.
      node.closest("[data-motion=transcript]")?.querySelector("[data-slot=thread-working]")
        ?.animate([{ opacity: 0 }, { opacity: 0, offset: 0.7 }, { opacity: 1 }], timing("--dur-4", "--ease"))
    }
  })
}
