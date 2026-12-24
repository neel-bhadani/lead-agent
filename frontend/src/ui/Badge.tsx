import { ToneIcon, type Tone } from './icons'

/** The word is needed: colour and shape only help. */
export function Badge({ tone = 'neutral', children }: { tone?: Tone; children: string }) {
  return <span className={`badge ${tone}`}><ToneIcon tone={tone} />{children}</span>
}
