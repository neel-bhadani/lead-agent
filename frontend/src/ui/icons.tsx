/** Each tone has its own shape, so nobody needs to see the colour. */
export type Tone = 'good' | 'attention' | 'bad' | 'neutral'

const SHAPES: Record<Tone, string> = {
  good: 'M3 8.5l3.2 3.2L13 4.8',
  attention: 'M8 3.2v5.6M8 12v.6',
  bad: 'M4 4l8 8M12 4l-8 8',
  neutral: 'M3.5 8h9',
}

export function ToneIcon({ tone }: { tone: Tone }) {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={SHAPES[tone]} />
    </svg>
  )
}
