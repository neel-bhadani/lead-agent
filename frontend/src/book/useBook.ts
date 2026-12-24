import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type RefObject } from 'react'
import { useLessMotion } from '../motion'

/** Turns the pages of the book. The address has the page, such as /#how-it-works, so links
 *  and the browser's Back button work. */

/** A little longer than the page change in book.css. */
export const TURN_MS = 180
/** Wheel events closer together than this are one movement, with its slow end. */
const WHEEL_PAUSE_MS = 180
const SWIPE_PX = 48
/** Phones use a swipe from the edge to go back. */
const EDGE_PX = 22

const listeners = new Set<() => void>()
function subscribe(changed: () => void) {
  listeners.add(changed)
  window.addEventListener('popstate', changed)
  return () => {
    listeners.delete(changed)
    window.removeEventListener('popstate', changed)
  }
}

export type Turn = { from: number; forward: boolean }

export function useBook(ids: readonly string[], book: RefObject<HTMLElement | null>) {
  const page = useSyncExternalStore(
    subscribe,
    () => Math.max(0, ids.indexOf(location.hash.slice(1))),
    () => 0, // in the build
  )
  const lessMotion = useLessMotion()
  /** False until React works. Until then book.css finds the page from the address. */
  const [ready, setReady] = useState(false)
  /** A direct link to a page opens it at once, without a page change from the cover. */
  const settled = useRef(false)
  const [shown, setShown] = useState(page)
  const [turn, setTurn] = useState<Turn>()

  if (page !== shown) {
    setShown(page)
    setTurn(settled.current && !lessMotion ? { from: shown, forward: page > shown } : undefined)
  }
  useEffect(() => {
    setReady(true)
    const timer = setTimeout(() => { settled.current = true })
    return () => clearTimeout(timer)
  }, [])
  useEffect(() => {
    if (!turn) return
    const timer = setTimeout(setTurn, TURN_MS, undefined)
    return () => clearTimeout(timer)
  }, [turn])

  const go = useCallback((next: number) => {
    if (next < 0 || next >= ids.length || next === page) return
    history.pushState(null, '', `#${ids[next]}`)
    listeners.forEach((changed) => changed())
  }, [ids, page])

  // A link or button on the old page can't keep the focus.
  useEffect(() => {
    const active = document.activeElement
    const old = active?.closest('.page')
    if (!ready || !old || old.id === ids[page]) return
    document.getElementById(ids[page]!)?.querySelector<HTMLElement>('h1, h2')?.focus({ preventScroll: true })
  }, [ids, page, ready])

  const wheel = useRef({ last: 0, used: false })
  useEffect(() => {
    const box = book.current!
    const current = () => document.getElementById(ids[page]!)!

    const keyDown = (event: KeyboardEvent) => {
      // Alt and an arrow is Back in the browser.
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
      const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key]
      if (!step) return
      event.preventDefault()
      go(page + step)
    }

    const wheelTurned = (event: WheelEvent) => {
      if (event.ctrlKey) return // zoom
      const now = event.timeStamp
      const state = wheel.current
      if (now - state.last > WHEEL_PAUSE_MS) state.used = false
      state.last = now
      const sideways = Math.abs(event.deltaX) > Math.abs(event.deltaY)
      const delta = sideways ? event.deltaX : event.deltaY
      if (state.used || Math.abs(delta) < 4) return
      state.used = true
      // A page with too much text for the screen scrolls first.
      if (!sideways && canScroll(current(), delta)) return
      go(page + Math.sign(delta))
    }

    let start: { x: number; y: number } | undefined
    const touchStart = (event: TouchEvent) => {
      const touch = event.touches[0]!
      const edge = touch.clientX < EDGE_PX || touch.clientX > innerWidth - EDGE_PX
      const zoomed = (window.visualViewport?.scale ?? 1) > 1.05
      start = event.touches.length > 1 || edge || zoomed ? undefined : { x: touch.clientX, y: touch.clientY }
    }
    const touchEnd = (event: TouchEvent) => {
      if (!start) return
      const touch = event.changedTouches[0]!
      const x = touch.clientX - start.x
      const y = touch.clientY - start.y
      start = undefined
      if (Math.abs(x) > SWIPE_PX && Math.abs(x) > 1.5 * Math.abs(y)) go(page + (x < 0 ? 1 : -1))
    }
    const touchCancel = () => { start = undefined }

    window.addEventListener('keydown', keyDown)
    box.addEventListener('wheel', wheelTurned, { passive: true })
    box.addEventListener('touchstart', touchStart, { passive: true })
    box.addEventListener('touchend', touchEnd)
    box.addEventListener('touchcancel', touchCancel)
    return () => {
      window.removeEventListener('keydown', keyDown)
      box.removeEventListener('wheel', wheelTurned)
      box.removeEventListener('touchstart', touchStart)
      box.removeEventListener('touchend', touchEnd)
      box.removeEventListener('touchcancel', touchCancel)
    }
  }, [book, go, ids, page])

  return { page, go, turn, ready }
}

function canScroll(element: HTMLElement, delta: number) {
  const { scrollTop, scrollHeight, clientHeight } = element
  return delta > 0 ? scrollTop + clientHeight < scrollHeight - 1 : scrollTop > 0
}
