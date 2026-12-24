import { useLayoutEffect, useRef, useState } from 'react'
import { Floor } from './Floor'
import { FLOORS } from './floors'

/** Four windows. Used until the real size is known, also in the HTML of the build. */
const FULL_WIDTH = 482

/** The building with its lift. `open` counts from 0, the floor at the bottom. */
export function Building({ open, onOpen }: { open: number; onOpen: (floor: number) => void }) {
  const floors = useRef<HTMLDivElement>(null)
  const [width, setWidth] = useState(FULL_WIDTH)
  useLayoutEffect(() => {
    const wall = floors.current!.querySelector('svg')!
    const measure = () => {
      if (wall.clientHeight) setWidth(Math.round((900 * wall.clientWidth) / wall.clientHeight) / 10)
    }
    measure()
    const sizes = new ResizeObserver(measure)
    sizes.observe(floors.current!)
    return () => sizes.disconnect()
  }, [])

  return (
    <div className="building">
      <svg className="roof" viewBox="0 0 640 64" preserveAspectRatio="none" aria-hidden="true">
        <path className="wall" d="M0 54h640v10H0zM70 14h92v40H70zM84 6h64v8H84zM470 0h4v54h-4zM452 12h40v3h-40zM458 22h28v3h-28zM250 34h120v20H250z" />
        <path className="sign" d="M262 40h96v4h-96z" />
      </svg>
      <div className="floors" ref={floors}>
        {FLOORS.map(({ title }, index) => (
          <Floor
            key={title}
            number={index + 1}
            title={title}
            light={index === open ? 'open' : index < open ? 'below' : 'above'}
            width={width}
            onOpen={() => onOpen(index)}
          />
        )).reverse()}
        <div className={`lift at-${open + 1}`} aria-hidden="true">{open + 1}</div>
      </div>
      <svg className="door" viewBox="0 0 640 58" preserveAspectRatio="none" aria-hidden="true">
        <path className="lamp" d="M262 10h52v48h-52zM320 10h52v48h-52z" />
        <path className="shop" d="M20 10h200v34H20zM412 10h200v34H412z" />
      </svg>
    </div>
  )
}
