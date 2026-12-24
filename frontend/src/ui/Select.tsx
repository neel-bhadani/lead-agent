import { useId, type SelectHTMLAttributes } from 'react'

type SelectProps = SelectHTMLAttributes<HTMLSelectElement> & { label: string }

/** The options come as children, so they can be in groups. */
export function Select({ label, ...rest }: SelectProps) {
  const id = useId()
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <select {...rest} className="input" id={id} />
    </div>
  )
}
