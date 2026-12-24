/** How much of a limit is used, in words and as a bar. */
export function Progress({ label, value, max }: { label: string; value: number; max: number }) {
  return (
    <label className="progress">
      <span>{label}</span> <span>{value} of {max}</span>
      <progress value={value} max={max || 1} />
    </label>
  )
}
