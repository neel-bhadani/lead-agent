import type { InputHTMLAttributes } from 'react'

type CheckProps = Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'role'> & { label: string }

/** For a choice that is sent with a form. */
export function Checkbox({ label, ...rest }: CheckProps) {
  return <label className="check"><input {...rest} type="checkbox" />{label}</label>
}

/** For something that is switched on or off at once. */
export function Switch({ label, ...rest }: CheckProps) {
  return <label className="check"><input {...rest} type="checkbox" role="switch" />{label}</label>
}
