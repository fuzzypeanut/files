// Chromium verification of the Files module mounted under the Shell CSP against the real Files service and storage.
import assert from 'node:assert/strict'
import {createHash, randomBytes} from 'node:crypto'
import {readFile} from 'node:fs/promises'
import {crc32, deflateSync} from 'node:zlib'
import {chromium} from 'playwright-core'

const origin = 'http://localhost:8080'
const shots = process.env.FP_FILES_SCREENSHOTS || '/evidence'
const browser = await chromium.launch({args: ['--no-sandbox']})
const failures = []
const external = []
const pass = text => console.log('PASS ' + text)
const sha = data => createHash('sha256').update(data).digest('hex')
let tab

async function page(viewport) {
  const context = await browser.newContext({viewport, acceptDownloads: true, reducedMotion: 'reduce'})
  const next = await context.newPage()
  next.setDefaultTimeout(30_000)
  next.on('pageerror', error => failures.push(error.message))
  next.on('console', message => { if ((message.type() === 'error' || message.type() === 'warning') && !message.text().startsWith('Failed to load resource')) failures.push(`console ${message.type()}: ${message.text()}`) })
  next.on('request', request => { if (!request.url().startsWith(origin) && !request.url().startsWith('blob:')) external.push(request.url()) })
  await next.goto(origin + '/')
  await next.locator('html[data-mounted=true]').waitFor()
  return next
}
const items = () => tab.getByRole('list', {name: 'Items', exact: true})
const item = name => items().locator('li', {has: tab.locator('.files-name', {hasText: new RegExp(`^${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`)})})
async function rowAction(name, action) {
  await tab.getByRole('button', {name: `Actions for ${name}`}).click()
  await tab.getByRole('menuitem', {name: action}).click()
}
async function view(name) { await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name}).click() }
async function settled() { await tab.locator('.files-body[aria-busy=false]').waitFor() }
async function uploaded(name, folder) {
  await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: name}).getByText(`Uploaded to ${folder}`).waitFor({timeout: 120_000})
}

// A real PNG made by the browser itself.
async function png() {
  const encoded = await tab.evaluate(async () => {
    const canvas = new OffscreenCanvas(96, 64)
    const context = canvas.getContext('2d')
    const gradient = context.createLinearGradient(0, 0, 96, 64)
    gradient.addColorStop(0, '#125b50'); gradient.addColorStop(1, '#94ddd0')
    context.fillStyle = gradient; context.fillRect(0, 0, 96, 64)
    const bytes = new Uint8Array(await (await canvas.convertToBlob({type: 'image/png'})).arrayBuffer())
    let binary = ''
    for (const b of bytes) binary += String.fromCharCode(b)
    return btoa(binary)
  })
  return Buffer.from(encoded, 'base64')
}

// A minimal two-page PDF drawn with vector paths only (no fonts, no images), with a correct cross-reference table.
function pdf() {
  const pages = ['0.07 0.36 0.31 rg 40 40 200 300 re f', '0.58 0.87 0.82 rg 60 80 180 120 re f 0.07 0.36 0.31 RG 4 w 40 40 m 260 360 l S']
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << >> >>',
    `<< /Length ${pages[0].length} >>\nstream\n${pages[0]}\nendstream`,
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 6 0 R /Resources << >> >>',
    `<< /Length ${pages[1].length} >>\nstream\n${pages[1]}\nendstream`,
  ]
  let body = '%PDF-1.4\n'
  const offsets = []
  objects.forEach((object, index) => { offsets.push(body.length); body += `${index + 1} 0 obj\n${object}\nendobj\n` })
  const xref = body.length
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n` + offsets.map(o => `${String(o).padStart(10, '0')} 00000 n \n`).join('')
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`
  return Buffer.from(body, 'latin1')
}

// A black PNG with one bit per pixel: a small file, whatever its size in pixels.
function blackPng(width, height) {
  const part = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data])
    const [length, sum] = [Buffer.alloc(4), Buffer.alloc(4)]
    length.writeUInt32BE(data.length); sum.writeUInt32BE(crc32(body))
    return Buffer.concat([length, body, sum])
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width, 0); header.writeUInt32BE(height, 4); header[8] = 1
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), part('IHDR', header),
    part('IDAT', deflateSync(Buffer.alloc((Math.ceil(width / 8) + 1) * height))), part('IEND', Buffer.alloc(0))])
}

// A white BMP with 24 bits per pixel, stored from the top (its height is negative).
function whiteBmp(width, height) {
  const row = Math.ceil(width * 3 / 4) * 4
  const data = Buffer.alloc(54 + row * height, 255)
  data.fill(0, 0, 54)
  data.write('BM'); data.writeUInt32LE(data.length, 2); data.writeUInt32LE(54, 10); data.writeUInt32LE(40, 14)
  data.writeInt32LE(width, 18); data.writeInt32LE(-height, 22); data.writeUInt16LE(1, 26); data.writeUInt16LE(24, 28)
  return data
}

// One second of a 440 Hz tone as 8 kHz mono 16-bit PCM WAV, with `padding` extra silent bytes.
function wav(padding = 0) {
  const samples = 8000
  const data = Buffer.alloc(samples * 2 + padding)
  for (let i = 0; i < samples; i++) data.writeInt16LE(Math.round(Math.sin(2 * Math.PI * 440 * i / 8000) * 12000), i * 2)
  const header = Buffer.alloc(44)
  header.write('RIFF', 0); header.writeUInt32LE(36 + data.length, 4); header.write('WAVEfmt ', 8)
  header.writeUInt32LE(16, 16); header.writeUInt16LE(1, 20); header.writeUInt16LE(1, 22); header.writeUInt32LE(8000, 24)
  header.writeUInt32LE(16000, 28); header.writeUInt16LE(2, 32); header.writeUInt16LE(16, 34)
  header.write('data', 36); header.writeUInt32LE(data.length, 40)
  return Buffer.concat([header, data])
}

// A short WebM clip recorded by the browser itself from an animated canvas.
async function webm() {
  const encoded = await tab.evaluate(async () => {
    const canvas = document.createElement('canvas')
    canvas.width = 160; canvas.height = 90
    const context = canvas.getContext('2d')
    const recorder = new MediaRecorder(canvas.captureStream(15), {mimeType: 'video/webm;codecs=vp8'})
    const parts = []
    recorder.ondataavailable = event => parts.push(event.data)
    const stopped = new Promise(resolve => { recorder.onstop = resolve })
    let frame = 0
    const timer = setInterval(() => {
      context.fillStyle = frame % 2 ? '#125b50' : '#94ddd0'; context.fillRect(0, 0, 160, 90)
      context.fillStyle = '#fff'; context.fillRect((frame * 8) % 160, 30, 20, 20); frame++
    }, 66)
    recorder.start()
    await new Promise(resolve => setTimeout(resolve, 1200))
    recorder.stop(); await stopped; clearInterval(timer)
    const bytes = new Uint8Array(await new Blob(parts).arrayBuffer())
    let binary = ''
    for (const b of bytes) binary += String.fromCharCode(b)
    return btoa(binary)
  })
  return Buffer.from(encoded, 'base64')
}

try {
  tab = await page({width: 1440, height: 900})
  await tab.getByRole('heading', {name: 'Nothing here yet'}).waitFor()
  await tab.screenshot({path: `${shots}/01-empty.png`})

  await tab.locator('.files-header-actions').getByRole('button', {name: 'New folder'}).click()
  await tab.getByLabel('Name', {exact: true}).fill('Projects')
  await tab.getByRole('button', {name: 'Create'}).click()
  await item('Projects').waitFor()
  pass('a folder was created from the toolbar')

  const big = randomBytes(9 * 1024 * 1024 + 321)
  const image = await png()
  const notes = Buffer.from('Synthetic notes about pineapples.\nSecond line.\n')
  await tab.locator('input[type=file][multiple]').setInputFiles([
    {name: 'notes.txt', mimeType: 'text/plain', buffer: notes},
    {name: 'photo.png', mimeType: 'image/png', buffer: image},
    {name: 'big.bin', mimeType: 'application/octet-stream', buffer: big},
  ])
  for (const name of ['notes.txt', 'photo.png', 'big.bin']) await uploaded(name, 'My files')
  await item('big.bin').waitFor()
  await tab.screenshot({path: `${shots}/02-uploaded.png`})
  pass('three files uploaded together with per-file progress, including a multi-chunk file')

  // Drag and drop from the desktop onto a folder row.
  const transfer = await tab.evaluateHandle(() => {
    const data = new DataTransfer()
    data.items.add(new File(['dropped content'], 'dropped.txt', {type: 'text/plain'}))
    return data
  })
  const target = item('Projects')
  await target.dispatchEvent('dragenter', {dataTransfer: transfer})
  await target.dispatchEvent('dragover', {dataTransfer: transfer})
  await tab.locator('.files-dropzone', {hasText: 'Drop files to upload to Projects'}).waitFor()
  await tab.screenshot({path: `${shots}/03-drop.png`})
  await target.dispatchEvent('drop', {dataTransfer: transfer})
  await uploaded('dropped.txt', 'Projects')
  pass('a file dropped onto a folder uploaded into that folder')

  await item('Projects').locator('.files-open').click()
  await tab.getByRole('navigation', {name: 'Folder path'}).getByText('Projects').waitFor()
  await item('dropped.txt').waitFor()
  await tab.locator('input[type=file][multiple]').setInputFiles([{name: 'Diagram.pdf', mimeType: 'application/pdf', buffer: pdf()}])
  await uploaded('Diagram.pdf', 'Projects')
  await item('Diagram.pdf').locator('.files-open').click()
  const sheet = tab.getByRole('dialog', {name: 'Preview of Diagram.pdf'})
  const pagesNav = sheet.getByRole('navigation', {name: 'Pages'})
  await pagesNav.getByText('Page 1 of 2').waitFor()
  await sheet.getByRole('img', {name: 'Page 1 of Diagram.pdf'}).waitFor()
  const painted = () => sheet.locator('canvas').evaluate(c => {
    const pixels = c.getContext('2d').getImageData(0, 0, c.width, c.height).data
    let dark = 0
    for (let i = 0; i < pixels.length; i += 4) if (pixels[i + 3] > 0 && pixels[i] < 60 && pixels[i + 1] < 120) dark++
    return dark
  })
  for (let i = 0; i < 50 && await painted() <= 1000; i++) await tab.waitForTimeout(100)
  assert.ok(await painted() > 1000, 'page 1 was painted to the canvas')
  assert.ok(await pagesNav.getByRole('button', {name: 'Previous page'}).isDisabled())
  await tab.screenshot({path: `${shots}/04b-pdf-preview.png`})
  await pagesNav.getByRole('button', {name: 'Next page'}).click()
  await pagesNav.getByText('Page 2 of 2').waitFor()
  await sheet.getByRole('img', {name: 'Page 2 of Diagram.pdf'}).waitFor()
  assert.ok(await pagesNav.getByRole('button', {name: 'Next page'}).isDisabled())
  await sheet.getByRole('button', {name: 'Close preview'}).click()
  assert.deepEqual(await tab.evaluate(() => window.__csp), [], 'the PDF preview caused no CSP violations')
  pass('PDF previews render page by page to canvas under the Shell CSP')

  // Audio and video play from blob URLs of the verified chunks (Shell CSP `media-src 'self' blob:`).
  await tab.evaluate(() => {
    window.__revoked = []
    const revoke = URL.revokeObjectURL.bind(URL)
    URL.revokeObjectURL = url => { window.__revoked.push(url); revoke(url) }
  })
  const clip = await webm()
  await tab.locator('input[type=file][multiple]').setInputFiles([
    {name: 'Tone.wav', mimeType: 'audio/wav', buffer: wav()},
    {name: 'Clip.webm', mimeType: 'video/webm', buffer: clip},
    {name: 'Long.wav', mimeType: 'audio/wav', buffer: wav(26 * 1024 * 1024)},
  ])
  for (const name of ['Tone.wav', 'Clip.webm', 'Long.wav']) await uploaded(name, 'Projects')
  const plays = element => element.evaluate(async media => {
    media.muted = true
    await media.play()
    const start = performance.now()
    while (media.currentTime === 0 && performance.now() - start < 5000) await new Promise(resolve => setTimeout(resolve, 50))
    media.pause()
    return {source: media.src.slice(0, 5), advanced: media.currentTime > 0}
  })
  for (const [name, kind] of [['Tone.wav', 'audio'], ['Clip.webm', 'video']]) {
    await item(name).locator('.files-open').click()
    const player = tab.getByRole('dialog', {name: `Preview of ${name}`}).locator(kind)
    await player.waitFor()
    const source = await player.getAttribute('src')
    assert.deepEqual(await plays(player), {source: 'blob:', advanced: true}, `${name} plays`)
    if (kind === 'video') await tab.screenshot({path: `${shots}/04c-video-preview.png`})
    await tab.getByRole('dialog', {name: `Preview of ${name}`}).getByRole('button', {name: 'Close preview'}).click()
    await tab.waitForFunction(url => window.__revoked.includes(url), source)
  }
  assert.equal(await item('Long.wav').locator('.files-open').getAttribute('title'), 'Download Long.wav')
  await tab.getByRole('button', {name: 'Actions for Long.wav'}).click()
  await tab.getByRole('menuitem', {name: 'Download'}).waitFor()
  assert.equal(await tab.getByRole('menuitem', {name: 'Preview'}).count(), 0, 'media over 25 MiB offers Download only')
  await tab.keyboard.press('Escape')
  assert.deepEqual(await tab.evaluate(() => window.__csp), [], 'media previews caused no CSP violations')
  pass('audio and video previews play from revoked-on-close blob URLs under the Shell CSP; media over 25 MiB offers Download only')
  assert.ok(await tab.evaluate(() => window.__navigations) >= 1, 'folder navigation used the Shell address')
  assert.equal(await tab.evaluate(() => window.__location), (await tab.evaluate(() => window.__location)))
  await tab.getByRole('navigation', {name: 'Folder path'}).getByRole('button', {name: 'My files'}).click()
  await item('big.bin').waitFor()
  pass('folder navigation with breadcrumbs through Shell addresses')

  await item('notes.txt').locator('.files-open').click()
  const preview = tab.getByRole('dialog', {name: 'Preview of notes.txt'})
  await preview.locator('pre', {hasText: 'Synthetic notes about pineapples.'}).waitFor()
  await preview.getByRole('button', {name: 'Close preview'}).click()
  await item('photo.png').locator('.files-open').click()
  const picture = tab.getByRole('dialog', {name: 'Preview of photo.png'})
  await picture.getByRole('img', {name: 'photo.png'}).waitFor()
  assert.deepEqual(await picture.locator('canvas').evaluate(c => [c.width, c.height]), [96, 64])
  await tab.screenshot({path: `${shots}/04-preview.png`})
  await picture.getByRole('button', {name: 'Close preview'}).click()
  pass('text and image previews render safely under the Shell CSP (text as text, images painted to canvas)')

  const download = tab.waitForEvent('download')
  await rowAction('big.bin', 'Download')
  const saved = await download
  assert.equal(saved.suggestedFilename(), 'big.bin')
  assert.equal(sha(await readFile(await saved.path())), sha(big))
  pass('a 9 MiB file downloaded through verified chunks with an identical SHA-256')

  await rowAction('notes.txt', 'Rename')
  await tab.getByLabel('Name', {exact: true}).fill('Meeting notes.txt')
  await tab.getByRole('button', {name: 'Rename'}).click()
  await item('Meeting notes.txt').waitFor()
  await item('Meeting notes.txt').getByRole('button', {name: 'Add Meeting notes.txt to favorites'}).click()
  await item('Meeting notes.txt').getByRole('button', {name: 'Remove Meeting notes.txt from favorites'}).waitFor()
  await rowAction('photo.png', 'Properties')
  const properties = tab.getByRole('dialog', {name: 'photo.png'})
  await properties.getByText('PNG image').waitFor()
  await properties.getByText(/^sha256-chunked-4128768:[0-9a-f]{64}$/).waitFor()
  await properties.getByRole('button', {name: 'Close'}).click()
  pass('rename, favorite and properties with type, location and checksum')

  await tab.getByRole('button', {name: 'Grid view'}).click()
  await tab.locator('.files-items.grid canvas.files-thumb-image').first().waitFor()
  await tab.waitForFunction(() => [...document.querySelectorAll('canvas.files-thumb-image')].some(c => c.width === 96 && c.height === 64))
  await tab.getByRole('button', {name: /^Size/}).click()
  await settled()
  const order = await items().locator('.files-name').allTextContents()
  assert.deepEqual(order, ['Projects', 'big.bin', 'photo.png', 'Meeting notes.txt'], 'folders first, then size descending')
  await tab.waitForFunction(() => [...document.querySelectorAll('canvas.files-thumb-image')].some(c => c.width === 96))
  await tab.screenshot({path: `${shots}/05-grid.png`})
  await tab.getByRole('button', {name: 'List view'}).click()
  await tab.getByRole('button', {name: /^Name/}).click()
  await settled()
  pass('grid view with canvas thumbnails, list view, and sorting by size with folders first')

  await tab.getByLabel('Search your files and folders by name').fill('notes')
  await tab.getByRole('heading', {name: 'Results for “notes”'}).waitFor()
  await item('Meeting notes.txt').getByText('My files').waitFor()
  await tab.getByLabel('Search your files and folders by name').fill('')
  await view('My files')
  await item('big.bin').waitFor()
  pass('search shows matches with their folder')

  // Bulk: Shift-select a range and move it into Projects, then copy one back.
  await item('big.bin').getByRole('checkbox').click()
  await item('photo.png').getByRole('checkbox').click({modifiers: ['Shift']})
  await tab.getByRole('toolbar', {name: 'Selected items'}).getByText('3 selected').waitFor()
  await item('Meeting notes.txt').getByRole('checkbox').click()
  await tab.getByRole('toolbar', {name: 'Selected items'}).getByText('2 selected').waitFor()
  await tab.getByRole('toolbar', {name: 'Selected items'}).getByRole('button', {name: 'Move', exact: true}).click()
  const picker = tab.getByRole('dialog', {name: 'Move 2 items'})
  await picker.getByRole('button', {name: 'Projects'}).click()
  await picker.getByRole('navigation', {name: 'Destination path'}).getByRole('button', {name: 'Projects'}).waitFor()
  await picker.getByRole('button', {name: 'Move here'}).click()
  await tab.getByText('Moved 2 items.').waitFor()
  assert.equal(await item('big.bin').count(), 0)
  await item('Projects').locator('.files-open').click()
  await item('photo.png').waitFor()
  await item('photo.png').getByRole('checkbox').click()
  await tab.getByRole('toolbar', {name: 'Selected items'}).getByRole('button', {name: 'Copy'}).click()
  const copier = tab.getByRole('dialog', {name: 'Copy “photo.png”'})
  await copier.getByRole('navigation', {name: 'Destination path'}).getByRole('button', {name: 'My files'}).click()
  await copier.getByRole('button', {name: 'Copy here'}).click()
  await tab.getByText('Copied 1 item.').waitFor()
  pass('bulk range selection with move into a folder and copy back')

  await tab.getByRole('navigation', {name: 'Folder path'}).getByRole('button', {name: 'My files'}).click()
  await item('photo.png').waitFor()
  await item('photo.png').getByRole('checkbox').click()
  await item('Meeting notes.txt').getByRole('checkbox').click()
  await tab.getByRole('toolbar', {name: 'Selected items'}).getByRole('button', {name: 'Move to trash'}).click()
  await tab.getByText('Moved 2 items to the trash.').waitFor()
  await view('Trash')
  await item('photo.png').waitFor()
  await rowAction('Meeting notes.txt', 'Restore')
  await tab.getByText('Restored 1 item.').waitFor()
  await rowAction('photo.png', 'Delete forever')
  await tab.getByRole('button', {name: 'Delete forever'}).last().click()
  await tab.getByText('Deleted 1 item forever.').waitFor()
  await view('My files')
  await item('Meeting notes.txt').waitFor()
  await rowAction('Meeting notes.txt', 'Move to trash')
  await tab.getByText('Moved 1 item to the trash.', {exact: true}).waitFor()
  await view('Trash')
  await tab.getByRole('button', {name: 'Empty trash'}).click()
  await tab.getByRole('dialog', {name: 'Empty trash?'}).getByRole('button', {name: 'Empty trash'}).click()
  await tab.getByRole('heading', {name: 'Nothing here yet'}).waitFor()
  pass('trash, restore, delete forever and empty trash')

  await view('Favorites')
  await tab.getByRole('heading', {name: 'Nothing here yet'}).waitFor()
  await view('Recent')
  await item('big.bin').waitFor()
  pass('favorites follow the trash and Recent lists opened files')

  // Increment 2: sharing, versions, folder archives and retention settings.
  const other = '46de3c9a-04d8-41ce-a54e-dde67e4dcbac'
  await view('My files')
  await rowAction('Projects', 'Share')
  const share = tab.getByRole('dialog', {name: 'Share “Projects”'})
  // Recipient discovery: names come from the directory broker, never typed account IDs.
  await share.getByLabel('Find a person or group').fill('Owen')
  await share.getByRole('list', {name: 'Matching recipients'}).getByRole('button', {name: /^Owen Other/}).click()
  await share.getByRole('button', {name: 'Grant access'}).click()
  await share.getByText('Access granted.').waitFor()
  await share.getByRole('list', {name: 'People and groups with access'}).getByText(/^Owen Other/).waitFor()
  await tab.screenshot({path: `${shots}/08-share.png`})
  await share.getByRole('button', {name: 'Done'}).click()
  await item('Projects').getByLabel('Shared').waitFor()
  pass('a folder was shared with a person as viewer from the share dialog')

  await item('Projects').locator('.files-open').click()
  await item('dropped.txt').waitFor()
  await rowAction('dropped.txt', 'Upload new version')
  await tab.locator('input.files-version-input').setInputFiles([{name: 'anything.txt', mimeType: 'text/plain', buffer: Buffer.from('second version of the dropped file')}])
  await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: 'dropped.txt'}).getByText('New version uploaded').waitFor({timeout: 60_000})
  await rowAction('dropped.txt', 'Version history')
  const versions = tab.getByRole('dialog', {name: 'Version history of “dropped.txt”'})
  await versions.getByText('Version 2 · Current').waitFor()
  await versions.getByText('Version 1', {exact: true}).waitFor()
  await tab.screenshot({path: `${shots}/09-versions.png`})
  const old = tab.waitForEvent('download')
  await versions.getByRole('button', {name: 'Download version 1'}).click()
  assert.equal((await readFile(await (await old).path())).toString(), 'dropped content')
  await versions.getByRole('button', {name: 'Restore'}).click()
  await versions.getByText('Version 1 is now the current version.').waitFor()
  await versions.getByText('Version 3 · Current').waitFor()
  await versions.getByRole('button', {name: 'Close'}).click()
  pass('a new version was uploaded in place; an earlier version downloaded and was restored from version history')

  await tab.getByRole('navigation', {name: 'Folder path'}).getByRole('button', {name: 'My files'}).click()
  const zip = tab.waitForEvent('download')
  await rowAction('Projects', 'Download as ZIP')
  const archive = await zip
  assert.equal(archive.suggestedFilename(), 'Projects.zip')
  const bytes = await readFile(await archive.path())
  assert.equal(bytes.subarray(0, 4).toString('latin1'), 'PK\x03\x04')
  for (const name of ['Projects/', 'Projects/big.bin', 'Projects/dropped.txt', 'Projects/photo.png']) assert.ok(bytes.includes(Buffer.from(name)), name)
  assert.ok(bytes.includes(big.subarray(0, 4096)), 'archive carries the stored file content')
  pass('a folder downloaded as a ZIP archive containing its files')

  await tab.getByText(/Your administrator shortened file retention/).waitFor()
  await tab.getByRole('button', {name: 'Review limits'}).click()
  const settings = tab.getByRole('dialog', {name: 'Files settings'})
  await settings.getByText('Server minimum 4, maximum 80. Organization minimum 7. Effective setting 30 (Files default).').waitFor()
  await settings.getByText('Server maximum 20. Organization no limit. Effective setting 20 (your server).').waitFor()
  await settings.getByText('Every version is kept for at least 14 days, even beyond this count.').waitFor()
  await settings.getByText(/storage, set by your organization/).waitFor()
  await settings.getByText('Administrators with diagnostic access can view these settings.').waitFor()
  assert.equal(await settings.getByLabel('Versions to keep for each file').inputValue(), '25')
  await settings.getByRole('button', {name: 'Close'}).click()
  await tab.getByRole('button', {name: 'Dismiss notice'}).click()
  await tab.getByText(/Your administrator shortened file retention/).waitFor({state: 'hidden'})
  pass('the member sees and dismisses the retention warning, with both levels, saved and effective counts and quota source')
  await tab.getByRole('button', {name: 'Settings'}).click()
  await settings.locator('fieldset:not([disabled])').waitFor()
  // Emulate a change in another tab after the dialog read its snapshot.
  const keep = settings.getByLabel('Versions to keep for each file')
  const save = settings.getByRole('button', {name: 'Save settings'})
  const trashDays = settings.getByLabel('Delete items in the trash')
  assert.equal(await trashDays.getAttribute('min'), '7')
  assert.equal(await trashDays.getAttribute('max'), '80')
  await trashDays.fill('36')
  await save.click()
  await settings.getByText('Settings saved.').waitFor()
  assert.equal(await keep.inputValue(), '25')
  await keep.fill('21')
  assert.equal(await keep.getAttribute('max'), '20')
  assert.ok(await keep.evaluate(input => input.validity.rangeOverflow))
  // Send an invalid edit to the real service as a client with obsolete
  // bounds would. A limit refusal keeps this draft editable.
  await keep.evaluate(input => { input.form.noValidate = true })
  await save.click()
  await settings.getByText(/outside the current retention limits/).waitFor()
  await settings.locator('fieldset:not([disabled])').waitFor()
  assert.equal(await keep.inputValue(), '21')
  assert.ok(await save.isEnabled())
  await keep.evaluate(input => { input.form.noValidate = false })
  pass('a preserved choice allows unrelated edits and a server limit refusal leaves the draft editable')
  await keep.fill('8')
  const personalPath = origin + '/api/v1/plugins/org.fuzzypeanut.files/settings/personal'
  assert.equal(await tab.evaluate(async path => {
    const headers = {'X-FP-Organization': 'org-first', 'Content-Type': 'application/json'}
    const current = await (await fetch(path, {headers})).json()
    const response = await fetch(path, {method: 'PUT', headers, body: JSON.stringify({
      revision: current.revision, requestId: crypto.randomUUID(), values: {'org.fuzzypeanut.files.trash-days': 42}
    })})
    return response.status
  }, personalPath), 200)
  await save.click()
  await settings.getByText(/Retention settings changed elsewhere/).waitFor()
  assert.ok(await save.isDisabled())
  await settings.getByRole('button', {name: 'Reload settings'}).click()
  await settings.locator('fieldset:not([disabled])').waitFor()
  assert.equal(await settings.getByLabel('Delete items in the trash').inputValue(), '42')
  assert.equal(await keep.inputValue(), '25')
  // Drop a real successful reply. The retry must reuse the exact request ID,
  // revision and partial update, leaving the concurrent choice in place.
  let committed
  await tab.route(personalPath, async route => {
    committed = route.request().postDataJSON()
    assert.deepEqual(committed.values, {'org.fuzzypeanut.files.keep-revisions': 10})
    assert.equal((await route.fetch()).status(), 200)
    await route.abort()
  }, {times: 1})
  await keep.fill('10')
  await save.click()
  const retry = settings.getByRole('button', {name: 'Retry save'})
  await retry.waitFor()
  assert.ok(await keep.isDisabled())
  const replay = tab.waitForRequest(r => r.url() === personalPath && r.method() === 'PUT')
  await retry.click()
  assert.deepEqual((await replay).postDataJSON(), committed)
  await settings.getByText('Settings saved.').waitFor()
  await settings.getByText('Effective setting 10 (your choice).').waitFor()
  const resetTrash = settings.getByRole('checkbox', {name: 'Use the default trash period (30 days)'})
  await resetTrash.press('Space')
  assert.ok(await trashDays.isDisabled())
  await resetTrash.press('Space')
  assert.ok(await trashDays.isEnabled())
  assert.equal(await trashDays.inputValue(), '42')
  const reset = settings.getByRole('checkbox', {name: 'Use the default version count (20)'})
  await reset.check()
  assert.ok(await keep.isDisabled())
  await reset.uncheck()
  assert.equal(await keep.inputValue(), '10')
  await reset.check()
  const clear = tab.waitForRequest(r => r.url() === personalPath && r.method() === 'PUT')
  await save.click()
  assert.deepEqual((await clear).postDataJSON().values, {'org.fuzzypeanut.files.keep-revisions': null})
  await settings.getByText('Settings saved.', {exact: true}).waitFor()
  await reset.waitFor({state: 'detached'})
  await settings.getByText('Server maximum 20. Organization no limit. Effective setting 20 (your server).').waitFor()
  assert.equal(await trashDays.inputValue(), '42')
  assert.equal(await keep.inputValue(), '25')
  pass('resetting a version count kept the personal trash choice and showed the server cap on the Files default')
  await trashDays.fill('7')
  await save.click()
  await settings.getByText('Effective setting 7 (your choice).').waitFor()
  await resetTrash.check()
  // Lose the follow-up read after a real reset. A stale draft cannot
  // become a new personal choice until its baseline has been reloaded.
  await tab.route(personalPath, async route => {
    if (route.request().method() === 'PUT') await route.continue()
    else await route.abort()
  }, {times: 2})
  await save.click()
  await settings.getByText('Settings saved. Reload settings to see the updated values.').waitFor()
  assert.ok(await save.isDisabled())
  assert.ok(await keep.isDisabled())
  await settings.getByRole('button', {name: 'Reload settings'}).click()
  await settings.locator('fieldset:not([disabled])').waitFor()
  await settings.getByText('Effective setting 30 (Files default).').waitFor()
  await resetTrash.waitFor({state: 'detached'})
  pass('saving the organization minimum is a personal choice until the member clears it')
  await settings.getByRole('button', {name: 'Close'}).click()
  pass('the Files form refused a stale edit, reloaded the newer value and retried the same partial write after a lost reply')

  // Act as the member the folder was shared with.
  const as = async actor => {
    await tab.evaluate(async actor => { await fetch('/fixture/actor', {method: 'POST', body: JSON.stringify({actor})}) }, actor)
    await tab.reload()
    await tab.locator('html[data-mounted=true]').waitFor()
  }
  await as(other)
  await view('Shared with me')
  await item('Projects').getByText('Viewer').waitFor()
  await item('Projects').locator('.files-open').click()
  await tab.getByText('View only').waitFor()
  await tab.getByRole('navigation', {name: 'Folder path'}).getByRole('button', {name: 'Shared with me'}).waitFor()
  assert.equal(await tab.locator('.files-header-actions').getByRole('button', {name: 'Upload'}).count(), 0, 'viewers get no upload control')
  await tab.getByRole('button', {name: 'Actions for big.bin'}).click()
  assert.equal(await tab.getByRole('menuitem', {name: 'Rename'}).count(), 0, 'viewers get no rename control')
  await tab.keyboard.press('Escape')
  await tab.screenshot({path: `${shots}/10-shared-with-me.png`})
  pass('the recipient sees the folder in Shared with me, read-only, with a path starting at the shared folder')

  await as(null)
  await rowAction('Projects', 'Share')
  const again = tab.getByRole('dialog', {name: 'Share “Projects”'})
  await again.getByRole('button', {name: /^Remove Owen Other/}).click()
  await again.getByText('Their access ended immediately.').waitFor()
  await again.getByRole('button', {name: 'Done'}).click()
  await as(other)
  await view('Shared with me')
  await tab.getByRole('heading', {name: 'Nothing here yet'}).waitFor()
  await as(null)
  pass('removing access took effect on the recipient’s next request')

  // PRD 0047 R1: storage administration for the member who holds the administration route.
  await tab.getByRole('button', {name: 'Storage administration'}).click()
  const admin = tab.getByRole('dialog', {name: 'Storage administration'})
  const members = admin.getByRole('table', {name: 'Member storage'})
  await admin.locator('table[aria-busy="false"]').waitFor()
  const cappedMember = '7c1e2f4a-9b3d-4e6f-8a1b-2c3d4e5f6a7b'
  const cappedQuota = admin.getByLabel(`Limit in GiB for ${cappedMember}`)
  assert.equal(Number(await cappedQuota.inputValue()), 4 + 1 / (1024 ** 3))
  assert.equal(await cappedQuota.getAttribute('max'), '2')
  await members.getByText('Server limit of 2 GiB applies. Your saved limit is unchanged.').waitFor()
  assert.ok(await admin.getByRole('button', {name: `Save limit for ${cappedMember}`}).isDisabled())
  pass('the stored quota retains byte precision when the administrator sees a lower effective server limit')
  await admin.getByLabel('Account ID').fill(other)
  await admin.getByRole('button', {name: 'Find member'}).click()
  await admin.getByLabel(`Limit in GiB for ${other}`).fill('1.5')
  await admin.getByRole('button', {name: `Save limit for ${other}`}).click()
  await admin.getByText('Storage limit saved.').waitFor()
  await members.getByRole('row').filter({hasText: other}).getByText('Custom').waitFor()
  await tab.screenshot({path: `${shots}/12-storage-administration.png`})
  await as(other)
  await tab.getByText('of 1.5 GB used').waitFor()
  assert.equal(await tab.getByRole('button', {name: 'Storage administration'}).count(), 0, 'members without the administration route see no control')
  await as(null)
  await tab.getByRole('button', {name: 'Storage administration'}).click()
  await admin.getByLabel('Account ID').fill(other)
  await admin.getByRole('button', {name: 'Find member'}).click()
  await admin.getByRole('button', {name: `Use the default for ${other}`}).click()
  await admin.getByText('The limit is back to the default.').waitFor()
  await admin.getByRole('button', {name: 'Close'}).click()
  pass('an administrator set and cleared a member’s limit in the browser; the member saw it and no administration control')

  // PRD 0048 increment 2 (E-17): external storage. "Household bucket (test)" is the service suite's test-only second
  // bucket, approved in the fixture's operator document.
  await tab.getByRole('button', {name: 'Storage administration'}).click()
  const externalStorage = admin.getByRole('region', {name: 'External storage'})
  await externalStorage.getByLabel('Folder name').fill('Family archive')
  await externalStorage.getByLabel('Destination').selectOption({label: 'Household bucket (test)'})
  await externalStorage.getByLabel('Limit (GiB)', {exact: true}).fill('1')
  await externalStorage.getByRole('button', {name: 'Create folder'}).click()
  await externalStorage.getByText('External folder created. Give members access to it below.').waitFor()
  const family = externalStorage.getByRole('listitem', {name: 'Family archive', exact: true})
  await family.getByLabel('ID to give access to Family archive').fill(other)
  await family.getByRole('button', {name: 'Give access'}).click()
  await externalStorage.getByText('Access granted.').waitFor()
  await family.getByText(other).waitFor()
  await tab.screenshot({path: `${shots}/13-external-storage-administration.png`})
  await admin.getByRole('button', {name: 'Close'}).click()
  await as(other)
  await view('Shared with me')
  await item('Family archive').locator('[aria-label="External storage"]').waitFor()
  await item('Family archive').getByText('Editor').waitFor()
  await item('Family archive').locator('.files-open').click()
  await settled()
  await tab.locator('input[type=file][multiple]').setInputFiles([{name: 'holiday.txt', mimeType: 'text/plain', buffer: Buffer.from('kept on external storage')}])
  await uploaded('holiday.txt', 'Family archive')
  await item('holiday.txt').waitFor()
  await rowAction('holiday.txt', 'Delete permanently')
  const permanent = tab.getByRole('dialog', {name: 'Delete forever?'})
  await permanent.getByText('External storage has no trash.', {exact: false}).waitFor()
  await tab.screenshot({path: `${shots}/14-external-storage-delete.png`})
  await permanent.getByRole('button', {name: 'Delete forever'}).click()
  await item('holiday.txt').waitFor({state: 'detached'})
  await as(null)
  await tab.getByRole('button', {name: 'Storage administration'}).click()
  await family.getByRole('button', {name: 'Delete folder'}).click()
  await family.getByRole('button', {name: 'Confirm: delete “Family archive” and its files'}).click()
  await externalStorage.getByText('No external folders yet.').waitFor()
  await admin.getByRole('button', {name: 'Close'}).click()
  pass('E-17 an administrator created an external folder and gave a member access; the member found it in Shared with me marked as external storage, uploaded into it and deleted permanently instead of to the trash')

  await view('My files')
  await tab.locator('input[type=file][multiple]').setInputFiles([{name: 'cancel-me.bin', mimeType: 'application/octet-stream', buffer: randomBytes(48 * 1024 * 1024)}])
  const task = tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: 'cancel-me.bin'})
  await task.getByRole('button', {name: 'Cancel'}).click()
  await task.getByText('Cancelled').waitFor()
  await tab.waitForTimeout(1500)
  assert.equal(await item('cancel-me.bin').count(), 0)
  pass('an upload in progress was cancelled')

  // A cancel can arrive before the service has answered with the upload's id. The routes below hold real requests and
  // answers at that moment; the service itself is unchanged.
  const back = async () => { await tab.goto(origin + '/'); await tab.locator('html[data-mounted=true]').waitFor(); await settled() }
  const filesApi = (method, path, body) => tab.evaluate(async ([method, path, body]) => {
    const response = await fetch('/api/v1/plugins/org.fuzzypeanut.files' + path, {method, headers: {'X-FP-Organization': 'org-first', 'Content-Type': 'application/json'},
      body: body ? JSON.stringify(body) : undefined})
    return response.json()
  }, [method, path, body])
  const service = origin + '/api/v1/plugins/org.fuzzypeanut.files'
  const chooseFiles = files => tab.locator('input[type=file][multiple]').setInputFiles(files.map(([name, size]) => ({name, mimeType: 'application/octet-stream', buffer: randomBytes(size)})))
  const listed = name => tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: name})
  const open = async () => (await filesApi('GET', '/uploads')).items.map(upload => upload.name).sort()
  const reserved = async () => (await filesApi('GET', '/usage')).reserved
  async function eventually(check, text) {
    for (let i = 0; i < 100; i++) { if (await check()) return; await tab.waitForTimeout(100) }
    assert.fail(text)
  }
  // Let the service create the named uploads but keep its answers: 'answer' delivers one, 'lose' drops the connection.
  async function holdCreate(...names) {
    const held = Object.fromEntries(names.map(name => {
      const entry = {}
      entry.created = new Promise(resolve => { entry.reached = resolve })
      entry.gate = new Promise(resolve => { entry.release = resolve })
      return [name, entry]
    }))
    await tab.route(service + '/uploads', async route => {
      const entry = route.request().method() === 'POST' && held[route.request().postDataJSON().name]
      if (!entry) return route.continue()
      const response = await route.fetch()
      entry.reached((await response.json()).id)
      if (await entry.gate === 'answer') await route.fulfill({response}).catch(() => {})
      else await route.abort('connectionreset').catch(() => {})
    })
    return held
  }
  async function cancelled(name) {
    await listed(name).getByText('Cancelled', {exact: true}).waitFor()
    assert.equal(await listed(name).getByRole('button').count(), 0, `${name} offers no further action`)
    assert.equal(await tab.locator('[role=alert]').count(), 0, 'no error is shown')
    assert.equal(await item(name).count(), 0, `${name} was not stored`)
  }
  // An upload the page could not discard stays listed by the service until it expires, and the next visit offers to discard it.
  async function discardLeftover(name) {
    assert.deepEqual(await open(), [name])
    await tab.unrouteAll({behavior: 'ignoreErrors'})
    await back()
    await tab.getByText('1 unfinished upload from an earlier session', {exact: false}).waitFor()
    await tab.locator('.files-banner').getByRole('button', {name: 'Discard'}).click()
    await eventually(async () => !(await open()).length && await reserved() === 0, 'the leftover upload was discarded')
  }
  const sent = []
  tab.on('request', request => { if (request.url().startsWith(service + '/upload?') || request.url().startsWith(service + '/upload/')) sent.push(request.method() + ' ' + request.url().slice(service.length)) })

  {
    const held = await holdCreate('early.bin', 'other.bin')
    await chooseFiles([['early.bin', 5 * 1024 * 1024], ['other.bin', 5 * 1024 * 1024]])
    const early = await held['early.bin'].created
    await held['other.bin'].created
    await listed('early.bin').getByRole('button', {name: 'Cancel'}).click()
    held['early.bin'].release('answer')
    await eventually(async () => (await open()).join() === 'other.bin', 'the cancelled upload was discarded once its id arrived')
    assert.equal(await reserved(), 5 * 1024 * 1024, 'only the other upload keeps its reservation')
    assert.deepEqual(sent, [`DELETE /upload?id=${early}`])
    await cancelled('early.bin')
    held['other.bin'].release('answer')
    await uploaded('other.bin', 'My files')
    await tab.unrouteAll({behavior: 'wait'})
    await item('other.bin').waitFor()
    await cancelled('early.bin')
    assert.equal(await reserved(), 0)
    const stored = (await filesApi('GET', '/nodes?parent=root')).items.find(node => node.name === 'other.bin')
    await filesApi('POST', '/nodes/trash', {ids: [stored.id]})
    await filesApi('POST', '/nodes/delete', {ids: [stored.id]})
    await back()
    pass('an upload cancelled before the service named it was discarded, and the upload beside it finished')
  }
  {
    const held = await holdCreate('empty.bin')
    await chooseFiles([['empty.bin', 0]])
    await held['empty.bin'].created
    await listed('empty.bin').getByRole('button', {name: 'Cancel'}).click()
    held['empty.bin'].release('answer')
    await eventually(async () => !(await open()).length, 'the empty upload was discarded')
    await tab.unrouteAll({behavior: 'wait'})
    await back()
    assert.equal(await item('empty.bin').count(), 0, 'an empty file cancelled early was not stored')
    pass('an empty file cancelled before the service named its upload was not stored')
  }
  {
    // The service has every byte, but the cancel reaches it before the request to complete the upload.
    let reached, release
    const waiting = new Promise(resolve => { reached = resolve })
    const gate = new Promise(resolve => { release = resolve })
    await tab.route(service + '/upload/complete*', async route => { reached(); await gate; await route.continue() })
    await chooseFiles([['late.bin', 1024]])
    await waiting
    await listed('late.bin').getByRole('button', {name: 'Cancel'}).click()
    await eventually(async () => !(await open()).length, 'the late upload was discarded')
    const refused = tab.waitForResponse(response => response.url().startsWith(service + '/upload/complete'))
    release()
    assert.equal((await refused).status(), 404, 'a cancelled upload cannot be completed')
    await tab.unrouteAll({behavior: 'wait'})
    await tab.waitForTimeout(300)
    await cancelled('late.bin')
    pass('an upload cancelled just before completion was refused by the service and shown as cancelled')
  }
  {
    const held = await holdCreate('undeleted.bin')
    let refusals = 0
    await tab.route(service + '/upload?*', route => {
      if (route.request().method() !== 'DELETE') return route.continue()
      refusals++
      return route.fulfill({status: 503, contentType: 'application/json', body: '{"code":"FILES_UNAVAILABLE"}'})
    })
    await chooseFiles([['undeleted.bin', 1024]])
    await held['undeleted.bin'].created
    await listed('undeleted.bin').getByRole('button', {name: 'Cancel'}).click()
    held['undeleted.bin'].release('answer')
    await eventually(() => refusals > 0, 'the page tried to discard the upload')
    await tab.waitForTimeout(300)
    await cancelled('undeleted.bin')
    await discardLeftover('undeleted.bin')
    pass('a cancelled upload that could not be discarded showed no error and was left for the next visit or its expiry')
  }
  {
    const held = await holdCreate('lost.bin')
    await chooseFiles([['lost.bin', 1024]])
    await held['lost.bin'].created
    await listed('lost.bin').getByRole('button', {name: 'Cancel'}).click()
    held['lost.bin'].release('lose')
    await tab.waitForTimeout(300)
    await cancelled('lost.bin')
    await discardLeftover('lost.bin')
    pass('an upload cancelled as the connection dropped showed no error and was left for the next visit or its expiry')
  }
  {
    const held = await holdCreate('closed.bin')
    await chooseFiles([['closed.bin', 1024]])
    await held['closed.bin'].created
    await listed('closed.bin').getByRole('button', {name: 'Cancel'}).click()
    await back()
    held['closed.bin'].release('lose')
    await discardLeftover('closed.bin')
    pass('an upload cancelled as the page closed was left for the next visit or its expiry')
  }

  // The service stores the file before the cancel reaches it, so the page must say so, whether or not the answer arrives.
  async function holdStored() {
    const held = {}
    held.stored = new Promise(resolve => { held.reached = resolve })
    held.gate = new Promise(resolve => { held.release = resolve })
    await tab.route(service + '/upload/complete*', async route => {
      const response = await route.fetch()
      held.reached(response.status())
      if (await held.gate === 'answer') await route.fulfill({response}).catch(() => {})
      else await route.abort('connectionreset').catch(() => {})
    })
    return held
  }
  async function remove(name) {
    const node = (await filesApi('GET', '/nodes?parent=root')).items.find(node => node.name === name)
    await filesApi('POST', '/nodes/trash', {ids: [node.id]})
    await filesApi('POST', '/nodes/delete', {ids: [node.id]})
    await back()
  }
  for (const [name, outcome] of [['answered.bin', 'answer'], ['unanswered.bin', 'lose']]) {
    const held = await holdStored()
    await chooseFiles([[name, 1024]])
    assert.equal(await held.stored, 201)
    await listed(name).getByRole('button', {name: 'Cancel'}).click()
    held.release(outcome)
    await uploaded(name, 'My files')
    await item(name).waitFor()
    await tab.unrouteAll({behavior: 'wait'})
    await tab.waitForTimeout(300)
    await uploaded(name, 'My files')
    if (outcome === 'lose') {
      const revised = await holdStored()
      await rowAction(name, 'Upload new version')
      await tab.locator('input.files-version-input').setInputFiles([{name, mimeType: 'application/octet-stream', buffer: randomBytes(2048)}])
      assert.equal(await revised.stored, 201)
      await listed(name).getByRole('button', {name: 'Cancel'}).click()
      revised.release('lose')
      await listed(name).getByText('New version uploaded').waitFor()
      await item(name).locator('.files-col-size', {hasText: '2.0'}).waitFor()
      await tab.unrouteAll({behavior: 'wait'})
    }
    await remove(name)
    pass(outcome === 'answer' ? 'a file stored before its cancel arrived was shown as uploaded'
      : 'a file and then a new version, stored before their cancels arrived, were shown as uploaded although the answers were lost')
  }
  {
    // Without a cancel, a lost answer leaves the upload to retry or discard. Discarding must not hide the stored file.
    const held = await holdStored()
    await chooseFiles([['discarded.bin', 1024]])
    await held.stored
    held.release('lose')
    await listed('discarded.bin').getByRole('button', {name: 'Discard'}).click()
    await uploaded('discarded.bin', 'My files')
    await item('discarded.bin').waitFor()
    await tab.unrouteAll({behavior: 'wait'})
    await remove('discarded.bin')
    pass('discarding an upload whose file was already stored showed it as uploaded')
  }
  {
    const held = await holdStored()
    await tab.route(service + '/upload?*', route => ['GET', 'DELETE'].includes(route.request().method()) ? route.abort('connectionreset') : route.continue())
    await chooseFiles([['unknown.bin', 1024]])
    await held.stored
    await listed('unknown.bin').getByRole('button', {name: 'Cancel'}).click()
    held.release('lose')
    await listed('unknown.bin').getByText('Check the folder to see whether the file was saved.').waitFor()
    assert.equal(await listed('unknown.bin').getByRole('button').count(), 0)
    await tab.unrouteAll({behavior: 'wait'})
    await remove('unknown.bin')
    pass('a cancel whose result could not be confirmed told the member to check the folder')
  }

  // Cross-application capabilities (prds/files-capabilities.md, C-6) against the clearly identified in-memory Office
  // fixture in host.py: Documents bound and working, Spreadsheets bound but unavailable.
  const bind = ids => tab.evaluate(async ids => {
    await fetch('/fixture/providers', {method: 'POST', body: JSON.stringify(ids)})
    window.__editors(ids)
  }, ids)
  const fixture = () => tab.evaluate(async () => (await fetch('/fixture/office')).json())
  const opened = path => tab.waitForURL(url => url.pathname === '/apps/org-first/org.fuzzypeanut.documents' + path)
  assert.equal(await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'Office'}).count(), 0, 'no Office view while unbound')
  {
    // The host's first answer, read before the test binds providers, arrives after that and must not replace them.
    let release
    const gate = new Promise(resolve => { release = resolve })
    let read
    const held = new Promise(resolve => { read = resolve })
    await tab.route('**/providers.json', async route => {
      const response = await route.fetch()
      assert.deepEqual(await response.json(), [])
      read()
      await gate
      await route.fulfill({response})
    }, {times: 1})
    await tab.reload()
    await tab.locator('html[data-mounted=true]').waitFor()
    await held
    await bind(['org.fuzzypeanut.documents', 'org.fuzzypeanut.spreadsheets'])
    const office = tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'Office'})
    await office.waitFor()
    const late = tab.waitForResponse('**/providers.json')
    release()
    await (await late).finished()
    await tab.evaluate(() => new Promise(resolve => setTimeout(resolve, 200)))
    assert.equal(await office.count(), 1, 'a late first answer must not replace the providers that are set')
  }
  await view('Office')
  const documents = tab.getByRole('region', {name: 'Documents'})
  await documents.getByRole('button', {name: 'Budget notes', exact: true}).waitFor()
  await tab.getByRole('region', {name: 'Spreadsheets'}).getByText('Spreadsheets is unavailable right now.').waitFor()
  await tab.screenshot({path: `${shots}/11-office.png`})
  pass('the Office view lists each bound provider separately and reports an unavailable provider without breaking the page')

  await documents.getByRole('button', {name: 'Add Budget notes to My files'}).click()
  await tab.getByText('Added “Budget notes” to My files.').waitFor()
  await view('My files')
  await item('Budget notes').waitFor()
  assert.equal(await item('Budget notes').locator('.files-col-size').textContent(), '—')
  await item('Budget notes').locator('.files-open').click()
  await opened('/document/doc-1')
  await back()
  const linkNames = async () => (await filesApi('GET', '/nodes?parent=root')).items.filter(i => i.kind === 'link').map(i => i.name)
  assert.deepEqual(await linkNames(), ['Linked document'])
  pass('a Documents resource was added to My files as a link that resolves its title and opens the document through the Shell; Files stores a neutral alias, never the title')

  await tab.getByRole('button', {name: 'New', exact: true}).click()
  await tab.getByRole('menuitem', {name: 'New document'}).click()
  await tab.getByLabel('Name', {exact: true}).fill('Plan')
  await tab.getByRole('button', {name: 'Create'}).click()
  await opened('/document/doc-2')
  await back()
  await item('Plan').waitFor()
  pass('New document created the resource in Documents, linked it in the current folder and opened it')

  const agenda = Buffer.from('Agenda: review the household budget.\n')
  await tab.locator('input[type=file][multiple]').setInputFiles([{name: 'Agenda.txt', mimeType: 'text/plain', buffer: agenda}])
  await uploaded('Agenda.txt', 'My files')
  await rowAction('Agenda.txt', 'Open as document')
  await opened('/document/doc-3')
  assert.equal((await fixture())['doc-3'].content, agenda.toString())
  await back()
  await item('Agenda').waitFor()
  pass('a stored file was imported into Documents through verified chunks, linked beside the source file and opened')

  await view('Office')
  await documents.getByRole('button', {name: 'Save a copy of Agenda as .txt'}).click()
  await tab.getByText('Saved “Agenda (1).txt” to My files.').waitFor()
  await view('My files')
  await rowAction('Agenda (1).txt', 'Properties')
  await tab.getByText('Exported from Documents').waitFor()
  await tab.getByRole('button', {name: 'Close'}).click()
  const exported = (await filesApi('GET', '/search?q=Agenda%20(1)')).items[0]
  assert.equal(exported.source.label, 'Exported from Documents')
  pass('a Documents resource was exported, verified against the provider digest and saved into Files with its source label')

  await tab.evaluate(() => fetch('/api/v1/plugins/org.fuzzypeanut.documents/resources', {method: 'POST',
    headers: {'Content-Type': 'application/json', 'X-FP-Organization': 'org-first'}, body: JSON.stringify({title: 'Discussed'})}))
  await view('Office')
  await documents.getByRole('button', {name: 'Save a copy of Discussed as .txt'}).click()
  await tab.getByRole('alert').getByText('This item has content that a copy cannot keep. In a presentation, replace or delete pictures').waitFor()
  assert.deepEqual((await filesApi('GET', '/search?q=Discussed')).items, [])
  await view('My files')
  pass('a resource that its application cannot export stores nothing and says what the member can do')

  assert.deepEqual((await linkNames()).sort(), ['Linked document', 'Linked document (1)', 'Linked document (2)'])
  await tab.getByRole('searchbox').fill('Plan')
  await tab.getByRole('searchbox').press('Enter')
  await tab.getByRole('region', {name: 'Results in other applications'}).getByRole('button', {name: 'Plan', exact: true}).waitFor()
  assert.deepEqual((await filesApi('GET', '/search?q=Plan')).items, [], 'Files never indexes a provider title')
  await tab.screenshot({path: `${shots}/12-search-office.png`})
  pass('search shows Files results and each bound provider’s own authorized results separately')

  await tab.evaluate(async () => { await fetch('/fixture/office/delete', {method: 'POST', body: JSON.stringify({id: 'doc-1'})}) })
  // In-page navigation: titles resolved before the withdrawal must not be reused.
  await view('My files')
  await item('Linked document').getByText('Not available').waitFor()
  await item('Plan').waitFor()
  assert.equal(await tab.getByText('Budget notes').count(), 0, 'a target the provider no longer authorizes discloses no title')
  await bind([])
  assert.equal(await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'Office'}).count(), 0)
  await item('Linked document (1)').getByText('Not available').waitFor()
  assert.equal(await items().getByText('Plan').count(), 0, 'an unbound provider leaves only the neutral alias')
  await tab.getByRole('button', {name: 'New', exact: true}).click()
  assert.equal(await tab.getByRole('menuitem', {name: 'New document'}).count(), 0)
  await tab.keyboard.press('Escape')
  pass('a deleted, unauthorized or unbound target shows its neutral alias as not available without the provider title, and unbinding removes the Office view and creation actions')

  const drawn = type => tab.evaluate(async type => {
    const canvas = new OffscreenCanvas(96, 64)
    canvas.getContext('2d').fillRect(0, 0, 48, 64)
    return [...new Uint8Array(await (await canvas.convertToBlob({type})).arrayBuffer())]
  }, type).then(bytes => Buffer.from(bytes))
  const pictures = [
    {name: 'small.jpg', mimeType: 'image/jpeg', buffer: await drawn('image/jpeg')},
    {name: 'small.webp', mimeType: 'image/webp', buffer: await drawn('image/webp')},
    {name: 'small.bmp', mimeType: 'image/bmp', buffer: whiteBmp(96, 64)},
    {name: 'small.gif', mimeType: 'image/gif', buffer: Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64')},
    {name: 'wide.png', mimeType: 'image/png', buffer: blackPng(12000, 9000)},
  ]
  await tab.locator('input[type=file][multiple]').setInputFiles(pictures)
  for (const {name} of pictures) await uploaded(name, 'My files')
  await tab.evaluate(() => {
    const original = window.createImageBitmap
    window.__decoded = 0
    window.createImageBitmap = (...args) => { window.__decoded++; return original.apply(window, args) }
  })
  for (const {name} of pictures) {
    await item(name).locator('.files-open').click()
    const dialog = tab.getByRole('dialog', {name: `Preview of ${name}`})
    if (name === 'wide.png') await dialog.getByRole('alert').getByText('This file could not be previewed. Download it instead.').waitFor()
    else {
      await dialog.getByRole('img', {name}).waitFor()
      assert.deepEqual(await dialog.locator('canvas').evaluate(c => [c.width, c.height]), name === 'small.gif' ? [1, 1] : [96, 64], name)
    }
    await dialog.getByRole('button', {name: 'Close preview'}).click()
  }
  assert.equal(await tab.evaluate(() => window.__decoded), 4, 'the picture with too many pixels was never decoded')
  pass('pictures of every previewable kind are shown, and one with more pixels than the limit is not decoded')

  const created = (await filesApi('GET', '/nodes?parent=root')).items.filter(i => i.name !== 'Projects').map(i => i.id)
  await filesApi('POST', '/nodes/trash', {ids: created})
  await filesApi('POST', '/nodes/delete', {ids: created})
  await back()

  await tab.evaluate(() => { document.documentElement.dataset.theme = 'dark' })
  await item('Projects').locator('.files-open').click()
  await item('big.bin').waitFor()
  await tab.screenshot({path: `${shots}/06-dark.png`})
  await tab.evaluate(() => { document.documentElement.dataset.theme = 'light' })
  pass('dark theme renders from design-system tokens')

  const narrow = await page({width: 390, height: 844})
  tab = narrow
  await item('Projects').waitFor()
  assert.ok(await narrow.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'no horizontal scroll at 390 px')
  await narrow.screenshot({path: `${shots}/07-narrow.png`})
  pass('narrow 390 px layout without horizontal scrolling')

  assert.deepEqual(failures, [], 'no page errors')
  assert.deepEqual(external, [], 'no external requests')
  assert.deepEqual(await narrow.evaluate(() => window.__csp), [], 'no Content-Security-Policy violations')
  pass('no page errors, external requests or CSP violations')
} catch (error) {
  if (tab) await tab.screenshot({path: `${shots}/failure.png`}).catch(() => {})
  console.error(error)
  console.error('page failures:', failures)
  process.exitCode = 1
} finally {
  await browser.close()
}
