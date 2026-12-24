import { useEffect, useId, useRef, type ReactNode } from 'react'

type DialogProps = {
  open: boolean
  title: string
  /** Also called for the Escape key. */
  onClose: () => void
  children: ReactNode
  /** The buttons at the bottom. */
  buttons: ReactNode
}

/** The browser's own dialog keeps the focus inside and gives it back after closing. */
export function Dialog({ open, title, onClose, children, buttons }: DialogProps) {
  const ref = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const dialog = ref.current!
    if (open && !dialog.open) dialog.showModal()
    if (!open && dialog.open) dialog.close()
  }, [open])
  return (
    <dialog ref={ref} className="dialog glass dense" aria-labelledby={id} onClose={onClose}>
      <h2 id={id}>{title}</h2>
      {children}
      <div className="dialog-buttons">{buttons}</div>
    </dialog>
  )
}
