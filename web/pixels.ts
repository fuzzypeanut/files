/** The largest pictures that are decoded, in pixels. A small file can hold a picture that needs gigabytes. */
export const THUMBNAIL = 50_000_000
export const PREVIEW = 100_000_000

/** The number of pixels that the header of a PNG, JPEG, GIF, WebP or BMP declares; Infinity if there is none. */
export function pixels(data: Uint8Array): number {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength)
  const tag = (at: number, length: number) => String.fromCharCode(...data.subarray(at, at + length))
  const uint24 = (at: number) => view.getUint16(at, true) | view.getUint8(at + 2) << 16
  try {
    if (tag(1, 3) === 'PNG') return view.getUint32(16) * view.getUint32(20)
    if (tag(0, 3) === 'GIF') return view.getUint16(6, true) * view.getUint16(8, true)
    // Heights are negative in a BMP that is stored from the top. The oldest header has 16-bit sizes.
    if (tag(0, 2) === 'BM') return view.getUint32(14, true) === 12 ? view.getUint16(18, true) * view.getUint16(20, true)
      : Math.abs(view.getInt32(18, true) * view.getInt32(22, true))
    if (tag(0, 4) === 'RIFF' && tag(8, 4) === 'WEBP') {
      if (tag(12, 4) === 'VP8X') return (uint24(24) + 1) * (uint24(27) + 1)
      if (tag(12, 4) === 'VP8 ') return (view.getUint16(26, true) & 0x3fff) * (view.getUint16(28, true) & 0x3fff)
      const bits = view.getUint32(21, true)
      return ((bits & 0x3fff) + 1) * ((bits >>> 14 & 0x3fff) + 1)
    }
    if (view.getUint16(0) === 0xffd8) {
      let most = 0
      for (let at = 2; at < data.length;) {
        if (view.getUint8(at) !== 0xff) break
        const marker = view.getUint8(at + 1)
        if (marker === 0xff) { at += 1; continue }
        if (marker === 0xda) break
        // A frame header: height and width follow the length and the precision.
        if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) most = Math.max(most, view.getUint16(at + 5) * view.getUint16(at + 7))
        at += marker === 0x01 || marker >= 0xd0 && marker <= 0xd8 ? 2 : 2 + view.getUint16(at + 2)
      }
      return most || Infinity
    }
  } catch { /* the header is not complete */ }
  return Infinity
}

let decoding: Promise<unknown> = Promise.resolve()

/** Decodes a picture of at most LIMIT pixels, one at a time: a folder can show many thumbnails at once. */
export function decode(parts: Uint8Array<ArrayBuffer>[], type: string, limit: number, signal: AbortSignal): Promise<ImageBitmap> {
  const blob = new Blob(parts, {type})
  const next = decoding.then(async () => {
    signal.throwIfAborted()
    if (pixels(new Uint8Array(await blob.arrayBuffer())) > limit) throw new Error('This picture is too large to show.')
    return createImageBitmap(blob)
  })
  decoding = next.catch(() => {})
  return next
}
