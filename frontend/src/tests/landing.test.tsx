import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { renderToString } from 'react-dom/server'
import { beforeEach, expect, test, vi } from 'vitest'
import Landing from '../pages/Landing'

const TITLES = [
  'It answers the first message',
  'It shows homes that fit',
  'It books the site visit',
  'It calls your team when needed',
  'It fits the way you work',
]

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
})

const button = (name: string) => screen.getByRole('button', { name })
const floor = (number: number) => button(`Floor ${number}: ${TITLES[number - 1]}`)
/** Exactly one floor is open, and the text, the lift and the lights agree. */
function expectFloor(number: number) {
  expect(screen.getAllByRole('heading', { level: 2 }).map((title) => title.textContent)).toEqual([TITLES[number - 1]])
  expect(document.querySelector('[aria-live="polite"] h2')!.textContent).toBe(TITLES[number - 1])
  expect(document.querySelector('.lift')!.className).toBe(`lift at-${number}`)
  TITLES.forEach((_, index) => {
    const light = index + 1 === number ? 'open' : index + 1 < number ? 'below' : 'above'
    expect(floor(index + 1).className).toBe(`floor ${light}`)
    expect(floor(index + 1).getAttribute('aria-current')).toBe(light === 'open' ? 'true' : null)
  })
  expect(button('Go up').getAttribute('aria-disabled')).toBe(number === 5 ? 'true' : null)
  expect(button('Go down').getAttribute('aria-disabled')).toBe(number === 1 ? 'true' : null)
}

test('floor 1 is open first and at the bottom', () => {
  render(<Landing />)
  expectFloor(1)
  const names = [...document.querySelectorAll('.floor')].map((item) => item.getAttribute('aria-label'))
  expect(names).toEqual(TITLES.map((title, index) => `Floor ${index + 1}: ${title}`).reverse())
})

test('a click on a floor opens it', async () => {
  render(<Landing />)
  for (const number of [3, 5, 2]) {
    await userEvent.click(floor(number))
    expectFloor(number)
  }
})

test('Go up and Go down stop at the top and at the bottom', async () => {
  render(<Landing />)
  await userEvent.click(button('Go down'))
  expectFloor(1)
  for (const number of [2, 3, 4, 5, 5]) {
    await userEvent.click(button('Go up'))
    expectFloor(number)
  }
  // The button keeps the focus, so the keyboard still works.
  expect(document.activeElement).toBe(button('Go up'))
  for (const number of [4, 3, 2, 1, 1]) {
    await userEvent.click(button('Go down'))
    expectFloor(number)
  }
})

test('the arrow keys move the lift, and the focus goes with it', async () => {
  render(<Landing />)
  await userEvent.keyboard('{ArrowDown}')
  expectFloor(1)
  await userEvent.keyboard('{ArrowUp}{ArrowUp}')
  expectFloor(3)
  await userEvent.keyboard('{Alt>}{ArrowUp}{/Alt}')
  expectFloor(3)
  floor(3).focus()
  await userEvent.keyboard('{ArrowDown}')
  expectFloor(2)
  expect(document.activeElement).toBe(floor(2))
  await userEvent.keyboard('{ArrowUp}{ArrowUp}{ArrowUp}{ArrowUp}')
  expectFloor(5)
})

test('if the page can scroll, the arrow keys only move the lift from the building', () => {
  render(<Landing />)
  vi.spyOn(document.documentElement, 'scrollHeight', 'get').mockReturnValue(900)
  vi.spyOn(document.documentElement, 'clientHeight', 'get').mockReturnValue(640)
  // fireEvent says false if the page kept the key for itself.
  expect(fireEvent.keyDown(document.body, { key: 'ArrowUp' })).toBe(true)
  expectFloor(1)
  floor(1).focus()
  expect(fireEvent.keyDown(floor(1), { key: 'ArrowUp' })).toBe(false)
  expectFloor(2)
})

test('both links and the note about the demo are there', () => {
  render(<Landing />)
  expect(screen.getByRole('link', { name: 'Try the demo' }).getAttribute('href')).toBe('/c/demo-homes')
  expect(screen.getByRole('link', { name: 'Log in' }).getAttribute('href')).toBe('/login')
  screen.getByText("The demo is a made-up builder, so don't use a real phone number.")
})

test.each([[1, 2], [250, 2], [360, 3], [482, 4], [900, 4]])('a wall of %i has %i whole windows', (width, count) => {
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(width)
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(90)
  render(<Landing />)
  expect(floor(1).querySelectorAll('g')).toHaveLength(count)
  if (width < 212) return // narrower than any screen
  const starts = [...floor(1).querySelectorAll('g')].map((item) => Number(/\((\S+) /.exec(item.getAttribute('transform')!)![1]))
  expect(starts[0]).toBeGreaterThanOrEqual(0)
  expect(starts.at(-1)! + 102).toBeLessThanOrEqual(width)
})

test('the HTML of the build has the text of all floors, without inline styles', () => {
  const html = renderToString(<Landing />)
  const text = new DOMParser().parseFromString(html, 'text/html')
  expect(text.querySelectorAll('h1')).toHaveLength(1)
  for (const title of TITLES) expect(text.body.textContent).toContain(title)
  expect(html).not.toContain('style=')
})
