import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from 'react'
import { ToneIcon } from './icons'

type Tone = 'good' | 'bad'
type Toast = { id: number; tone: Tone; text: string }

const ToastContext = createContext<(tone: Tone, text: string) => void>(() => {})
const SHOWN_FOR_MS = 6000

/** Good news goes away by itself. A problem stays until somebody closes it. */
export function Toasts({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([])
  const last = useRef(0)
  const close = (id: number) => setToasts((all) => all.filter((toast) => toast.id !== id))
  const show = useCallback((tone: Tone, text: string) => {
    const id = ++last.current
    setToasts((all) => [...all, { id, tone, text }])
    if (tone === 'good') setTimeout(close, SHOWN_FOR_MS, id)
  }, [])
  return (
    <ToastContext value={show}>
      {children}
      <div className="toasts" role="status">
        {toasts.map(({ id, tone, text }) => (
          <div key={id} className={`toast ${tone}`}>
            <ToneIcon tone={tone} />
            <p>{text}</p>
            <button type="button" onClick={() => close(id)}>Close</button>
          </div>
        ))}
      </div>
    </ToastContext>
  )
}

/** Use it as: const toast = useToast(); toast('good', 'Saved') */
export const useToast = () => useContext(ToastContext)
