import { useEffect, useRef, useState } from 'react'
import { createDrawing, STILL_TIME, type Colours } from './drawing'
import './sky.css'

const REDUCED_MOTION = '(prefers-reduced-motion: reduce)'
const TWINKLE_EVERY_MS = 120
/** After a break, go on where it stopped instead of jumping. */
const LONGEST_STEP_MS = 60

function coloursOf(element: Element): Colours {
  const style = getComputedStyle(element)
  const read = (name: string) => style.getPropertyValue(name).trim()
  return {
    aurora: read('--aurora'),
    violet: read('--violet'),
    text: read('--text'),
    glow: read('--city-glow'),
    far: read('--city-far'),
    near: read('--city-near'),
  }
}

/** Fills its parent. It only moves while somebody can see it, and never if the visitor
 *  asked for less motion. `still` is for pages that need no movement at all. */
export function Sky({ still = false }: { still?: boolean }) {
  const box = useRef<HTMLDivElement>(null)
  const back = useRef<HTMLCanvasElement>(null)
  const front = useRef<HTMLCanvasElement>(null)
  const [paused, setPaused] = useState(false)
  const [reduced, setReduced] = useState(() => matchMedia(REDUCED_MOTION).matches)
  const clock = useRef(STILL_TIME)
  const moves = !still && !paused && !reduced

  useEffect(() => {
    const query = matchMedia(REDUCED_MOTION)
    const update = () => setReduced(query.matches)
    query.addEventListener('change', update)
    return () => query.removeEventListener('change', update)
  }, [])

  useEffect(() => {
    const drawing = createDrawing(back.current!, front.current!, coloursOf(box.current!))
    let request = 0
    let before = 0
    let twinkled = 0
    let onScreen = false

    const frame = (now: number) => {
      clock.current += Math.min(now - before, LONGEST_STEP_MS) / 1000
      before = now
      drawing.draw(clock.current)
      if (now - twinkled > TWINKLE_EVERY_MS) {
        twinkled = now
        drawing.twinkle(clock.current)
      }
      request = requestAnimationFrame(frame)
    }
    const startOrStop = () => {
      const run = moves && onScreen && !document.hidden
      if (run && !request) {
        before = performance.now()
        request = requestAnimationFrame(frame)
      } else if (!run) {
        cancelAnimationFrame(request)
        request = 0
      }
    }
    const resized = new ResizeObserver(([entry]) => {
      const { width, height } = entry!.contentRect
      if (!width || !height) return
      drawing.resize(width, height, devicePixelRatio)
      drawing.draw(clock.current)
      drawing.twinkle(clock.current)
    })
    const seen = new IntersectionObserver(([entry]) => {
      onScreen = entry!.isIntersecting
      startOrStop()
    })
    resized.observe(box.current!)
    seen.observe(box.current!)
    document.addEventListener('visibilitychange', startOrStop)
    return () => {
      cancelAnimationFrame(request)
      resized.disconnect()
      seen.disconnect()
      document.removeEventListener('visibilitychange', startOrStop)
    }
  }, [moves])

  return (
    <>
      <div ref={box} className="sky" data-moving={moves} aria-hidden="true">
        <canvas ref={back} />
        <canvas ref={front} />
      </div>
      {!still && !reduced && (
        <button type="button" className="sky-switch" onClick={() => setPaused(!paused)}>
          {paused ? 'Play animation' : 'Pause animation'}
        </button>
      )}
    </>
  )
}
