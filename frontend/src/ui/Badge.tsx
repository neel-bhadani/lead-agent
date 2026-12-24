/** Each tone has its own shape in ui.css: circle, triangle, square and ring. */
export type Tone = 'good' | 'attention' | 'bad' | 'neutral'

/** The word is needed: colour and shape only help. */
export function Badge({ tone = 'neutral', children }: { tone?: Tone; children: string }) {
  return <span className={`badge ${tone}`}>{children}</span>
}
