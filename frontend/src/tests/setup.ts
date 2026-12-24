import { cleanup } from '@testing-library/react'
import { afterEach, beforeEach, vi } from 'vitest'
import { forget } from '../dashboard/data'

// What jsdom, the browser of these tests, doesn't have.
window.scrollTo = vi.fn() as typeof window.scrollTo
window.matchMedia = ((query: string) => ({
  matches: true, media: query, addEventListener() {}, removeEventListener() {},
})) as unknown as typeof window.matchMedia
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true }
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false
  this.dispatchEvent(new Event('close'))
}

beforeEach(() => {
  forget()
  sessionStorage.clear()
  history.replaceState(null, '', '/')
})
afterEach(cleanup)

// The sky behind the login is drawn on a canvas, which jsdom can't do.
vi.mock('../sky/Sky', () => ({ Sky: () => null }))
