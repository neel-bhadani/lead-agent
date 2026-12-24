import { useSyncExternalStore } from 'react'

const LESS_MOTION = '(prefers-reduced-motion: reduce)'

function subscribe(changed: () => void) {
  const query = matchMedia(LESS_MOTION)
  query.addEventListener('change', changed)
  return () => query.removeEventListener('change', changed)
}

/** If the visitor asked their device for less motion. The build has no device, so there
 *  the answer is no. */
export const useLessMotion = () =>
  useSyncExternalStore(subscribe, () => matchMedia(LESS_MOTION).matches, () => false)
