/** Draws the aurora, the stars and the city. It knows nothing about React.
 *
 *  Two canvases, to keep it light:
 *  - the aurora is very small and the browser scales it up, which also makes it soft
 *  - stars and city are sharp, but drawn once. Later only a few stars change. */

/** One pixel of the small canvas is this many pixels on the page. */
const AURORA_SCALE = 6
const MAX_AURORA_WIDTH = 260
const MAX_PIXEL_RATIO = 2
const STRIP_HEIGHT = 64
/** Where the aurora is in a still picture. */
export const STILL_TIME = 21

export type Colours = Record<'aurora' | 'violet' | 'text' | 'glow' | 'far' | 'near', string>

type Star = { x: number; y: number; size: number; phase: number }

/** Always the same row of numbers, so the city looks the same on every visit. */
function randomNumbers(seed: number) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0
    let n = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    n = (n + Math.imul(n ^ (n >>> 7), 61 | n)) ^ n
    return ((n ^ (n >>> 14)) >>> 0) / 4294967296
  }
}

const withAlpha = (hex: string, alpha: number) =>
  hex + Math.round(alpha * 255).toString(16).padStart(2, '0')

/** One column of light: violet at the top, green and brightest near the bottom edge. */
function strip(top: string, bottom: string) {
  const canvas = document.createElement('canvas')
  canvas.width = 1
  canvas.height = STRIP_HEIGHT
  const pen = canvas.getContext('2d')!
  const light = pen.createLinearGradient(0, 0, 0, STRIP_HEIGHT)
  light.addColorStop(0, withAlpha(top, 0))
  light.addColorStop(0.3, withAlpha(top, 0.16))
  light.addColorStop(0.62, withAlpha(bottom, 0.42))
  light.addColorStop(0.88, withAlpha(bottom, 1))
  light.addColorStop(1, withAlpha(bottom, 0))
  pen.fillStyle = light
  pen.fillRect(0, 0, 1, STRIP_HEIGHT)
  return canvas
}

/** The curtains of light. `at` and `length` are parts of the height. */
const BANDS = [
  { at: 0.44, length: 0.4, wave: 0.09, folds: 0.0052, speed: 0.2, light: 0.42, violet: false },
  { at: 0.58, length: 0.34, wave: 0.07, folds: 0.0085, speed: 0.27, light: 0.3, violet: false },
  { at: 0.3, length: 0.34, wave: 0.05, folds: 0.004, speed: 0.15, light: 0.2, violet: true },
]

export function createDrawing(back: HTMLCanvasElement, front: HTMLCanvasElement, colours: Colours) {
  const aurora = back.getContext('2d')!
  const sharp = front.getContext('2d')!
  const green = strip(colours.violet, colours.aurora)
  const violet = strip(colours.violet, colours.violet)
  let width = 0
  let height = 0
  let twinkling: Star[] = []

  function drawStar(star: Star, light: number) {
    sharp.globalAlpha = light
    sharp.fillStyle = colours.text
    sharp.beginPath()
    sharp.arc(star.x, star.y, star.size, 0, 7)
    sharp.fill()
    sharp.globalAlpha = 1
  }

  /** Sets the size, and draws what never moves. */
  function resize(newWidth: number, newHeight: number, pixelRatio: number) {
    width = newWidth
    height = newHeight
    back.width = Math.min(MAX_AURORA_WIDTH, Math.ceil(width / AURORA_SCALE))
    back.height = Math.ceil(height / AURORA_SCALE)
    const ratio = Math.min(pixelRatio, MAX_PIXEL_RATIO)
    front.width = Math.round(width * ratio)
    front.height = Math.round(height * ratio)
    sharp.setTransform(ratio, 0, 0, ratio, 0, 0)

    const random = randomNumbers(7)
    const cityHeight = Math.min(height * 0.3, 250)
    twinkling = []
    const count = Math.min(170, Math.round((width * height) / 5200))
    for (let i = 0; i < count; i++) {
      const star = {
        x: random() * width,
        y: random() * (height - cityHeight * 1.5), // above the glow
        size: 0.35 + random() ** 3 * 1.15,
        phase: random() * 6,
      }
      if (i % 5 === 0) twinkling.push(star)
      else drawStar(star, 0.3 + random() * 0.5)
    }
    const glow = sharp.createLinearGradient(0, height - cityHeight * 1.5, 0, height)
    glow.addColorStop(0, withAlpha(colours.glow, 0))
    glow.addColorStop(1, colours.glow)
    sharp.fillStyle = glow
    sharp.fillRect(0, height - cityHeight * 1.5, width, cityHeight * 1.5)
    drawCity(sharp, width, height, cityHeight, colours, random)
  }

  /** `time` is in seconds. */
  function draw(time: number) {
    const w = back.width
    const h = back.height
    const toPage = width / w
    aurora.clearRect(0, 0, w, h)
    aurora.globalCompositeOperation = 'lighter'
    for (const band of BANDS) {
      const t = time * band.speed
      const light = band.violet ? violet : green
      for (let x = -12; x < w + 12; x++) {
        const at = x * toPage * band.folds
        const wave = Math.sin(at + t) + 0.45 * Math.sin(at * 2.3 - t * 1.4)
        // Where the curtain folds, columns come close together and get brighter.
        const fold = 7 * Math.sin(at * 2.6 + t * 0.8) + 3 * Math.sin(at * 6.3 - t)
        const rays = 0.74 + 0.17 * Math.sin(x * 0.55 + t * 2.1) + 0.09 * Math.sin(x * 1.7 - t * 3)
        const slow = 0.6 + 0.4 * Math.sin(at * 0.9 - t * 0.7 + 1)
        const length = h * band.length * (0.8 + 0.2 * Math.sin(x * 0.35 + t))
        const bottom = h * (band.at + wave * band.wave)
        aurora.globalAlpha = band.light * rays * slow
        aurora.drawImage(light, x + fold, bottom - length, 2, length)
      }
    }
  }

  function twinkle(time: number) {
    for (const star of twinkling) {
      const room = star.size + 1
      sharp.clearRect(star.x - room, star.y - room, room * 2, room * 2)
      drawStar(star, 0.35 + 0.6 * Math.abs(Math.sin(time * 0.7 + star.phase)))
    }
  }

  return { resize, draw, twinkle }
}

type Pen = CanvasRenderingContext2D
type Random = () => number

/** Two rows of buildings. The near row has flats with lit windows, water tanks on the
 *  roofs, and one tower that is still being built. */
function drawCity(pen: Pen, width: number, height: number, cityHeight: number, colours: Colours, random: Random) {
  pen.fillStyle = colours.far
  for (let x = -20; x < width; ) {
    const w = 26 + random() * 44
    const h = cityHeight * (0.34 + random() * 0.4)
    pen.fillRect(x, height - h, w + 1, h)
    if (random() < 0.3) pen.fillRect(x + w * 0.25, height - h - 9, w * 0.5, 10)
    x += w + (random() < 0.25 ? 12 : 0)
  }

  // Far enough to the right that the buttons don't hide it.
  const site = width * (width < 700 ? 0.6 : 0.74)
  let siteIsDrawn = false
  for (let x = -14; x < width; ) {
    const w = 40 + random() * 46
    if (!siteIsDrawn && x > site) {
      siteIsDrawn = true
      drawBuildingSite(pen, x + 8, height, cityHeight, colours.near)
      x += 104
      continue
    }
    const h = cityHeight * (0.2 + random() ** 1.6 * 0.56)
    drawBuilding(pen, x, height, w, h, colours, random)
    x += w + random() * 16
  }
  pen.fillStyle = colours.near
  pen.fillRect(0, height - 8, width, 8)
}

function drawBuilding(pen: Pen, x: number, ground: number, w: number, h: number, colours: Colours, random: Random) {
  const top = ground - h
  pen.fillStyle = colours.near
  pen.fillRect(x, top, w, h)
  const roof = random()
  if (roof < 0.4) {
    // A water tank on short legs
    pen.fillRect(x + w * 0.58, top - 12, 15, 8)
    pen.fillRect(x + w * 0.58 + 2, top - 5, 2, 6)
    pen.fillRect(x + w * 0.58 + 11, top - 5, 2, 6)
  } else if (roof < 0.65) {
    pen.fillRect(x + w * 0.18, top - 11, w * 0.4, 12)
    pen.fillRect(x + w * 0.36, top - 26, 1.5, 16)
  } else if (roof < 0.85) {
    // Balconies on one side
    for (let y = top + 9; y < ground - 12; y += 13) pen.fillRect(x + w, y, 4, 2)
  }
  pen.fillStyle = colours.text
  for (let y = top + 9; y < ground - 14; y += 13) {
    for (let at = x + 7; at < x + w - 8; at += 10) {
      if (random() > 0.2) continue
      pen.globalAlpha = 0.28 + random() * 0.5
      pen.fillRect(at, y, 4, 5)
    }
  }
  pen.globalAlpha = 1
}

/** Open floors on pillars, and a crane next to them. */
function drawBuildingSite(pen: Pen, x: number, ground: number, cityHeight: number, colour: string) {
  const h = cityHeight * 0.56
  pen.fillStyle = colour
  for (let y = ground - h; y < ground; y += 14) pen.fillRect(x, y, 56, 3)
  for (const pillar of [0, 17, 35, 53]) pen.fillRect(x + pillar, ground - h - 7, 3, h + 7)
  pen.fillRect(x + 20, ground - h, 14, h)

  const mast = x + 74
  const top = ground - cityHeight * 0.92
  pen.fillRect(mast, top - 10, 4, ground - top + 10)
  pen.fillRect(mast - 78, top, 108, 3)
  pen.fillRect(mast + 20, top, 11, 10) // the counterweight
  pen.strokeStyle = colour
  pen.lineWidth = 1.2
  pen.beginPath()
  pen.moveTo(mast - 74, top)
  pen.lineTo(mast + 2, top - 11)
  pen.lineTo(mast + 28, top)
  pen.moveTo(mast - 50, top)
  pen.lineTo(mast - 50, top + 24)
  pen.stroke()
  pen.fillRect(mast - 56, top + 24, 12, 4)
}
