import { act, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { renderToString } from 'react-dom/server'
import { beforeEach, expect, test, vi } from 'vitest'
import Landing from '../pages/Landing'

const TITLES = [
  'Reply to every property enquiry, day or night',
  'A slow reply can lose a buyer',
  'From first message to site visit',
  'Everything in one place',
  'You stay in control',
]

let lessMotion = true
beforeEach(() => {
  lessMotion = true
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.stubGlobal('matchMedia', () => ({ matches: lessMotion, addEventListener() {}, removeEventListener() {} }))
})

const button = (name: string) => screen.getByRole('button', { name })
/** Exactly one page is open, and all others are closed for the keyboard too. */
function expectPage(number: number) {
  expect(screen.getByRole('status').textContent).toBe(`${number} of 5: ${TITLES[number - 1]}`)
  const pages = [...document.querySelectorAll('.page')]
  expect(pages.map((page) => page.classList.contains('open'))).toEqual(TITLES.map((_, i) => i === number - 1))
  expect(pages.map((page) => page.hasAttribute('inert'))).toEqual(TITLES.map((_, i) => i !== number - 1))
}
/** The browser's Back button. jsdom answers a little later, like a browser. */
const goBack = () => act(() => new Promise<void>((done) => {
  window.addEventListener('popstate', () => done(), { once: true })
  history.back()
}))

test('Next and Back turn the pages and stop at the ends', async () => {
  render(<Landing />)
  expectPage(1)
  await userEvent.click(button('Back'))
  expectPage(1)
  expect(button('Back').getAttribute('aria-disabled')).toBe('true')
  for (const page of [2, 3, 4, 5, 5]) {
    await userEvent.click(button('Next'))
    expectPage(page)
  }
  expect(button('Next').getAttribute('aria-disabled')).toBe('true')
  // The button keeps the focus, so the next Enter works too.
  expect(document.activeElement).toBe(button('Next'))
  await userEvent.click(button('Back'))
  expectPage(4)
})

test('the arrow keys turn the pages, but not together with Alt', async () => {
  render(<Landing />)
  await userEvent.keyboard('{ArrowRight}{ArrowRight}')
  expectPage(3)
  await userEvent.keyboard('{ArrowLeft}')
  expectPage(2)
  await userEvent.keyboard('{Alt>}{ArrowLeft}{/Alt}')
  expectPage(2)
})

test('every page has its own link, and Back in the browser works', async () => {
  history.replaceState(null, '', '/#how-it-works')
  render(<Landing />)
  expectPage(3)
  await userEvent.click(screen.getByRole('link', { name: 'Page 5: You stay in control' }))
  expect(location.hash).toBe('#in-control')
  expectPage(5)
  expect(screen.getByRole('link', { name: /^Page 5/ }).getAttribute('aria-current')).toBe('page')
  await goBack()
  expect(location.hash).toBe('#how-it-works')
  expectPage(3)
})

test('an unknown link opens the cover', () => {
  history.replaceState(null, '', '/#something-else')
  render(<Landing />)
  expectPage(1)
})

test('a page turns with movement, or without it if the visitor wants less', async () => {
  lessMotion = false
  const { unmount } = render(<Landing />)
  const book = () => document.querySelector('.book')!
  await userEvent.click(button('Next'))
  expect(book().getAttribute('data-turn')).toBe('forward')
  await vi.waitFor(() => expect(book().hasAttribute('data-turn')).toBe(false))
  expect(document.querySelectorAll('.leaving')).toHaveLength(0)
  await userEvent.click(button('Back'))
  expect(book().getAttribute('data-turn')).toBe('back')
  unmount()

  lessMotion = true
  render(<Landing />)
  await userEvent.click(button('Next'))
  expectPage(2)
  expect(book().hasAttribute('data-turn')).toBe(false)
})

test('one wheel movement turns one page', () => {
  render(<Landing />)
  const book = document.querySelector('.book')!
  const wheel = (time: number, deltaY: number) => {
    const event = new WheelEvent('wheel', { deltaY, bubbles: true })
    Object.defineProperty(event, 'timeStamp', { value: time })
    act(() => { book.dispatchEvent(event) })
  }
  for (let time = 1000; time < 1800; time += 40) wheel(time, 60) // with its slow end
  expectPage(2)
  wheel(2400, 60)
  expectPage(3)
  wheel(3000, -60)
  expectPage(2)
})

test('a swipe to the side turns one page, and a swipe up or from the edge none', () => {
  render(<Landing />)
  const book = document.querySelector('.book')!
  const swipe = (from: [number, number], to: [number, number]) => {
    fireEvent.touchStart(book, { touches: [{ clientX: from[0], clientY: from[1] }] })
    fireEvent.touchEnd(book, { changedTouches: [{ clientX: to[0], clientY: to[1] }] })
  }
  swipe([300, 300], [150, 310])
  expectPage(2)
  swipe([200, 500], [260, 200])
  expectPage(2)
  swipe([5, 300], [200, 300])
  expectPage(2)
  swipe([150, 300], [300, 300])
  expectPage(1)
})

test('if the open page had the focus, the title of the next one gets it', async () => {
  render(<Landing />)
  within(document.getElementById('cover')!).getByRole('link', { name: 'Try the demo' }).focus()
  await userEvent.keyboard('{ArrowRight}')
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: TITLES[1] }))
})

test('the text of all pages and both links are in the HTML of the build', () => {
  const html = renderToString(<Landing />)
  const text = new DOMParser().parseFromString(html, 'text/html')
  expect([...text.querySelectorAll('h1, h2')].map((title) => title.textContent)).toEqual(TITLES)
  expect(text.querySelectorAll('h1')).toHaveLength(1)
  for (const part of ['Your assistant can.', '2 BHK in Baner under 90 lakh?', "CRM setup depends on your CRM's API.", 'It books a visit only after the buyer confirms']) {
    expect(text.body.textContent).toContain(part)
  }
  const top = text.querySelector('.book-top')!
  expect(top.querySelector('a[href="/c/demo-homes"]')!.textContent).toBe('Try the demo')
  expect(top.querySelector('a[href="/login"]')!.textContent).toBe('Log in')
})
