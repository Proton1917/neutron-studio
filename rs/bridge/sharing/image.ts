type CanvasSize = { width: number; height: number; pixelRatio: number; backgroundColor: string }

export async function renderSvg(svg: string, { width, height, pixelRatio, backgroundColor }: CanvasSize) {
  if (!svg.startsWith('data:image/svg+xml')) throw new Error('无法生成消息图片。')
  const image = new Image()
  image.src = svg
  // Unlike requestAnimationFrame, decode settles for an offscreen WebKit document.
  await image.decode()
  const canvas = document.createElement('canvas')
  // Bound both dimensions and the WebKit canvas area before allocating a long conversation.
  const ratio = Math.min(pixelRatio, 32767 / Math.max(width, height), Math.sqrt(16777216 / (width * height)))
  canvas.width = Math.floor(width * ratio)
  canvas.height = Math.floor(height * ratio)
  const ctx = canvas.getContext('2d')
  if (!ctx || !canvas.width || !canvas.height) throw new Error('消息图片尺寸超出可用范围。')
  if (backgroundColor) {
    ctx.fillStyle = backgroundColor
    ctx.fillRect(0, 0, canvas.width, canvas.height)
  }
  ctx.drawImage(image, 0, 0, canvas.width, canvas.height)
  return canvas
}

export async function fontSource(source: string) {
  const url = new URL(source)
  if (url.protocol !== location.protocol || url.host !== location.host || url.username || url.password) return
  const ext = /\.(woff2?|otf|ttf)$/i.exec(url.pathname)?.[1].toLowerCase()
  if (!ext) return
  const response = await fetch(url, { credentials: 'omit', redirect: 'error' })
  if (!response.ok) return
  const bytes = new Uint8Array(await response.arrayBuffer())
  let binary = ''
  for (let offset = 0; offset < bytes.length; offset += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000))
  }
  return 'url(data:font/' + ext + ';base64,' + btoa(binary) + ')'
}
