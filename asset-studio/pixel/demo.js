import { newSprite, setPixel, drawLine, drawRect } from './editor.js'

export const COURIER_PALETTE = ['#101329', '#1b2040', '#2c2852', '#443563', '#68527c', '#abb0df', '#e0dded', '#f9eed7', '#263d52', '#387478', '#56b9a3', '#adf0ce', '#814968', '#bd6680', '#f3978a', '#ffd4a1', '#5659a0', '#8185d1', '#aaa7ef', '#242333', '#efbf66', '#d4884d', '#98503c', '#ea7959']
export function hexColor(hex) { const value = Number.parseInt(hex.slice(1), 16); return { r: value >> 16, g: value >> 8 & 255, b: value & 255, a: 255 } }

/** Original, editable pixel artwork. All five layers and eight cels are native RGBA. */
export function createMoonlitCourierDemo() {
  const doc = newSprite(128, 96, 8, 140, 5)
  doc.layers.forEach((layer, i) => { layer.name = ['Midnight sky', 'Moon & skyline', 'Rooftop garden', 'Moon courier', 'Fireflies'][i] })
  doc.palette = COURIER_PALETTE.map((hex, i) => ({ ...hexColor(hex), name: 'Moonlight ' + (i + 1) }))
  doc.tags = [{ name: 'Midnight delivery', from: 0, to: 7, loopDir: 0, repeat: 0 }]
  for (let frame = 0; frame < 8; frame++) {
    let layer = 0
    const pixel = (x, y, c) => setPixel(doc, frame, layer, x, y, hexColor(c))
    const rect = (x, y, w, h, c) => drawRect(doc, frame, layer, x, y, x + w - 1, y + h - 1, hexColor(c), true)
    const line = (x, y, xx, yy, c) => drawLine(doc, frame, layer, x, y, xx, yy, hexColor(c))
    const disk = (cx, cy, radius, c) => { for (let y = -radius; y <= radius; y++) for (let x = -radius; x <= radius; x++) if (x * x + y * y <= radius * radius) pixel(cx + x, cy + y, c) }
    rect(0, 0, 128, 28, '#101329'); rect(0, 28, 128, 22, '#1b2040'); rect(0, 50, 128, 46, '#2c2852')
    for (let i = 0; i < 46; i++) pixel((i * 37 + 13) % 126, (i * 17 + 5) % 53, i % 4 === 0 ? '#abb0df' : '#443563')
    layer = 1
    disk(94, 24, 14, '#68527c'); disk(93, 23, 12, '#e0dded'); disk(88, 19, 11, '#101329')
    rect(99, 29, 3, 2, '#abb0df'); rect(101, 22, 2, 3, '#abb0df')
    for (let i = 0; i < 15; i++) {
      const x = i * 10 - 2, h = 9 + (i * 13) % 19
      rect(x, 72 - h, 8, h, i % 3 ? '#242333' : '#443563')
      rect(x + 1, 70 - h, 6, 2, '#68527c')
      for (let y = 76 - h; y < 69; y += 5) { pixel(x + 2, y, i % 3 ? '#814968' : '#bd6680'); pixel(x + 5, y, '#5659a0') }
    }
    line(4, 42, 27, 42, '#443563'); line(10, 39, 24, 39, '#443563'); line(106, 47, 124, 47, '#68527c')
    layer = 2
    rect(0, 76, 128, 20, '#101329'); rect(0, 75, 128, 3, '#5659a0'); rect(0, 78, 128, 2, '#2c2852')
    rect(0, 81, 128, 1, '#443563'); rect(0, 90, 128, 1, '#443563')
    for (let x = 0; x < 128; x += 16) { rect(x, 82, 1, 8, '#2c2852'); rect(x + 8, 91, 1, 5, '#2c2852') }
    rect(8, 48, 2, 28, '#443563'); rect(5, 46, 8, 3, '#263d52'); rect(6, 42, 6, 4, '#adf0ce'); rect(7, 41, 4, 1, '#f9eed7')
    rect(3, 74, 12, 1, '#387478')
    // A tiny roof garden and glowing delivery terminal.
    for (const [x, y] of [[19, 70], [25, 73], [108, 72], [118, 69]]) {
      line(x, y + 3, x, y - 6, '#387478'); line(x, y - 2, x - 4, y - 5, '#56b9a3'); line(x, y, x + 4, y - 4, '#56b9a3'); pixel(x, y - 7, '#adf0ce')
    }
    rect(101, 61, 9, 14, '#443563'); rect(102, 62, 7, 5, '#387478'); rect(103, 63, 5, 3, '#adf0ce'); rect(104, 70, 3, 2, '#bd6680')
    rect(31, 71, 14, 4, '#263d52'); rect(32, 70, 12, 1, '#387478'); rect(35, 66, 5, 4, '#56b9a3'); rect(36, 65, 3, 1, '#adf0ce')
    layer = 3
    const bob = [0, -1, -1, 0, 0, 1, 1, 0][frame], foot = [0, 1, 2, 1, 0, -1, -2, -1][frame]
    // Hoverboard, its warm reflection, and the courier's boots.
    rect(54, 74, 28, 1, '#387478'); rect(58, 73, 21, 1, '#56b9a3')
    rect(53, 69 + bob, 31, 2, '#101329'); rect(55, 68 + bob, 27, 1, '#8185d1'); rect(58, 71 + bob, 7, 1, '#adf0ce'); rect(74, 71 + bob, 6, 1, '#adf0ce')
    rect(63 + foot, 62 + bob, 5, 6, '#242333'); rect(73 - foot, 62 + bob, 5, 6, '#242333'); rect(62 + foot, 67 + bob, 7, 1, '#abb0df'); rect(72 - foot, 67 + bob, 7, 1, '#abb0df')
    // Swept tail and russet ears keep the silhouette readable at one pixel.
    line(77, 59 + bob, 86, 53 + bob, '#98503c'); rect(83, 48 + bob, 6, 8, '#ea7959'); rect(86, 46 + bob, 4, 5, '#ffd4a1')
    rect(60, 48 + bob, 20, 15, '#101329'); rect(62, 48 + bob, 16, 14, '#387478'); rect(63, 49 + bob, 4, 12, '#56b9a3'); rect(62, 60 + bob, 16, 3, '#263d52')
    rect(58, 50 + bob, 5, 9, '#263d52'); rect(58, 57 + bob, 4, 3, '#efbf66')
    // Parcel strapped across the backpack.
    rect(76, 46 + bob, 9, 15, '#242333'); rect(77, 47 + bob, 7, 12, '#d4884d'); rect(78, 48 + bob, 5, 3, '#efbf66'); rect(80, 47 + bob, 1, 12, '#ffd4a1')
    rect(61, 35 + bob, 17, 15, '#101329'); rect(62, 35 + bob, 15, 12, '#ea7959'); rect(62, 31 + bob, 5, 7, '#98503c'); rect(73, 31 + bob, 4, 7, '#98503c'); rect(63, 32 + bob, 2, 4, '#ffd4a1'); rect(74, 32 + bob, 2, 4, '#ffd4a1')
    rect(64, 37 + bob, 12, 7, '#242333'); rect(65, 38 + bob, 10, 4, '#adf0ce'); rect(65, 38 + bob, 3, 1, '#f9eed7'); rect(69, 38 + bob, 1, 4, '#56b9a3')
    rect(66, 45 + bob, 9, 2, '#ffd4a1'); rect(61, 47 + bob, 17, 3, '#bd6680'); rect(77, 48 + bob, 9, 2, '#f3978a'); rect(84, 47 + bob + (frame % 3 === 0 ? 1 : 0), 6, 2, '#bd6680')
    layer = 4
    for (let i = 0; i < 12; i++) {
      const x = (i * 29 + 21 + Math.floor(frame / 2)) % 125, y = 29 + (i * 13 + frame) % 41
      pixel(x, y, i % 3 === frame % 3 ? '#f9eed7' : '#56b9a3')
      if (i % 4 === frame % 4) { pixel(x - 1, y, '#387478'); pixel(x + 1, y, '#387478'); pixel(x, y - 1, '#387478'); pixel(x, y + 1, '#387478') }
    }
    const trail = frame % 3
    rect(44 - trail * 2, 70 + bob, 6, 1, '#56b9a3'); rect(36 - trail * 2, 71 + bob, 4, 1, '#387478')
  }
  return doc
}
