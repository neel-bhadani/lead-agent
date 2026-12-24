/** Who or what is behind a window: a person, a sofa, a lamp with a table, or a plant. */
const THINGS = [
  'M22 74V50h16v24zM30 50a9 9 0 1 0-.1 0',
  'M14 74V56h48v18zM14 56v-9h8v9z',
  'M54 74V38l-9-9h18l-9 9zM20 74V58h20v16z',
  'M30 74c-3-13-12-15-13-25 9 1 13 8 13 13 0-9 5-15 13-17 0 12-9 15-12 29z',
]
const WINDOW = 102

type FloorProps = {
  number: number
  title: string
  /** The open floor is lit, the floors below it a little, the floors above it not. */
  light: 'open' | 'below' | 'above'
  /** The width of the wall. Its height is always 90. */
  width: number
  onOpen: () => void
}

/** One floor. Only as many whole windows as fit, so none is ever cut. */
export function Floor({ number, title, light, width, onOpen }: FloorProps) {
  const count = Math.max(2, Math.min(4, Math.floor((width - 8) / 112)))
  const gap = (width - count * WINDOW) / (count + 1)
  return (
    <button
      type="button"
      className={`floor ${light}`}
      aria-label={`Floor ${number}: ${title}`}
      aria-current={light === 'open' ? 'true' : undefined}
      data-floor={number}
      onClick={onOpen}
    >
      <svg viewBox={`0 0 ${width} 90`} aria-hidden="true">
        {Array.from({ length: count }, (_, index) => (
          <g key={index} transform={`translate(${(gap + index * (WINDOW + gap)).toFixed(1)} 0)`}>
            <path className="lamp" d="M0 16h102v58H0z" />
            <path className="thing" d={THINGS[((number - 1) * 3 + index * 5) % THINGS.length]} />
            <path className="blind" d="M0 16h102v7H0z" />
            <path className="wall" d="M50 16h3v58h-3z" />
            <path className="off" d="M-1 15h104v60H-1z" />
            <path className="off shine" d="M0 16h50v26H0z" />
          </g>
        ))}
      </svg>
      <span className="floor-number">{number}</span>
    </button>
  )
}
