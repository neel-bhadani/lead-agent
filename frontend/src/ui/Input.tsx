import { useId, type InputHTMLAttributes, type Ref } from 'react'
import { ToneIcon } from './icons'

type InputProps = InputHTMLAttributes<HTMLInputElement> & {
  label: string
  hint?: string
  error?: string
  ref?: Ref<HTMLInputElement>
}

/** An input always has a visible label. Hint and error are read out with it. */
export function Input({ label, hint, error, ...rest }: InputProps) {
  const id = useId()
  const described = [hint && `${id}-hint`, error && `${id}-error`].filter(Boolean).join(' ')
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <input {...rest} id={id} aria-describedby={described || undefined} aria-invalid={error ? true : undefined} />
      {hint && <p id={`${id}-hint`} className="hint">{hint}</p>}
      {error && <p id={`${id}-error`} className="field-error"><ToneIcon tone="bad" />{error}</p>}
    </div>
  )
}
