// Persistent owner-dev verification of Files in the unified workspace, through the loopback Workspace Shell with
// temporary synthetic accounts. Phases (argument 2 is the account file in /check):
//   signin USER | apps USER | owner USER | recipient USER | member USER | withdrawn USER | quota USER |
//   persisted USER | cleanup USER
// /check/recipient.json holds the recipient's synthetic {actor, displayName} and the display name (groupName) of the
// files-review group, as recipient discovery shows them. Not run against persistent owner-dev without authorization.
import assert from 'node:assert/strict'
import {createHash, createHmac, randomBytes} from 'node:crypto'
import {readFile, writeFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const origin = 'https://fp-app.localhost:18443'
const org = 'owner-contacts'
const files = `${origin}/apps/${org}/org.fuzzypeanut.files`
const route = '/api/v1/plugins/org.fuzzypeanut.files'
const CHUNK = 4 * 1024 * 1024 - 64 * 1024
const [phase, user] = process.argv.slice(2)
const pass = text => console.log(`PASS ${user}: ${text}`)
const sha = data => createHash('sha256').update(data).digest('hex')
const apps = [
  ['org.fuzzypeanut.contacts', '/books'], ['org.fuzzypeanut.calendar', '/calendars'], ['org.fuzzypeanut.documents', '/library'],
  ['org.fuzzypeanut.mail', '/accounts'], ['org.fuzzypeanut.spreadsheets', '/workbooks'], ['org.fuzzypeanut.presentations', '/decks'],
  ['org.fuzzypeanut.files', '/usage'],
]

function totp(input) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = input.toUpperCase().replace(/[^A-Z2-7]/g, '').split('').map(c => alphabet.indexOf(c).toString(2).padStart(5, '0')).join('')
  const secret = Buffer.from((bits.match(/.{8}/g) || []).map(value => parseInt(value, 2)))
  const time = Buffer.alloc(8)
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)))
  const hash = createHmac('sha1', secret).update(time).digest()
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, '0')
}

const account = JSON.parse(await readFile(`/check/${user}.json`, 'utf8'))
const stateFile = '/check/files-state.json'
const state = async () => JSON.parse(await readFile(stateFile, 'utf8').catch(() => '{}'))
const save = async values => writeFile(stateFile, JSON.stringify({...await state(), ...values}), {mode: 0o600})
const browser = await chromium.launch({args: ['--no-sandbox']})
let tab
try {
  const context = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900}, acceptDownloads: true,
    storageState: phase === 'signin' ? undefined : `/check/${user}-session.json`})
  tab = await context.newPage()
  tab.setDefaultTimeout(30_000)
  const errors = []
  tab.on('pageerror', error => errors.push(error.message))
  const api = async (method, path, {data, raw, expected = 200, headers = {}} = {}) => {
    const response = await context.request.fetch(origin + route + path, {method, data: raw ?? data,
      headers: {'X-FP-Organization': org, Origin: origin, ...(raw ? {'Content-Type': 'application/json'} : {}), ...headers}})
    const allowed = Array.isArray(expected) ? expected : [expected]
    assert.ok(allowed.includes(response.status()), `${method} ${path}: ${response.status()} ${(await response.text()).slice(0, 200)}`)
    const text = await response.text()
    return text ? JSON.parse(text) : null
  }
  const upload = async (name, bytes, parent = 'root', replace) => {
    const begun = await api('POST', '/uploads', {data: {parent, name, size: bytes.length, ...(replace ? {replace} : {})}, expected: 201})
    for (let offset = 0; offset < bytes.length; offset += CHUNK) {
      const part = bytes.subarray(offset, offset + CHUNK)
      await api('PUT', `/upload?id=${begun.id}&offset=${offset}&sha256=${sha(part)}`, {raw: part})
    }
    return api('POST', `/upload/complete?id=${begun.id}`, {expected: 201})
  }
  const download = async id => {
    const first = await api('GET', `/content/chunk?id=${id}&seq=0`)
    const parts = [Buffer.from(first.data, 'base64')]
    for (let seq = 1; seq < first.chunks; seq++) parts.push(Buffer.from((await api('GET', `/content/chunk?id=${id}&seq=${seq}`)).data, 'base64'))
    return Buffer.concat(parts)
  }
  const item = name => tab.getByRole('list', {name: 'Items'}).locator('li', {has: tab.locator('.files-name', {hasText: name})})
  const rowAction = async (name, action) => {
    await tab.getByRole('button', {name: `Actions for ${name}`}).click()
    await tab.getByRole('menuitem', {name: action, exact: true}).click()
  }

  if (phase === 'signin') {
    await new Promise(resolve => setTimeout(resolve, 30_000 - Date.now() % 30_000 + 500))
    const response = await context.request.post(`${origin}/api/v1/auth/local/login`, {headers: {Origin: origin},
      data: {login: account.login, password: account.password, code: totp(account.seed)}})
    assert.equal(response.status(), 200, await response.text())
    await writeFile(`/check/${user}-session.json`, JSON.stringify(await context.storageState()), {mode: 0o600})
    pass('signed in to the loopback Workspace Shell with password and authenticator code')
  } else if (phase === 'apps') {
    for (const [plugin, path] of apps) {
      const loaded = tab.waitForResponse(r => r.url().includes(`/api/v1/plugins/${plugin}/`) && r.status() === 200)
      await tab.goto(`${origin}/apps/${org}/${plugin}`)
      await loaded
      const response = await context.request.get(`${origin}/api/v1/plugins/${plugin}${path}`, {headers: {'X-FP-Organization': org}})
      assert.equal(response.status(), 200, `${plugin}${path}`)
      await tab.waitForTimeout(800)
      await tab.screenshot({path: `/evidence/app-${plugin.split('.').pop()}.png`})
      pass(`${plugin} mounted from its signed module in the unified workspace and answered an authenticated request`)
    }
    assert.deepEqual(errors, [], 'no page errors')
  } else if (phase === 'owner') {
    // A rerun first removes the synthetic owner's previous verification folder.
    const stale = (await api('GET', '/nodes?parent=root')).items.filter(i => i.name === 'Owner-dev check').map(i => i.id)
    if (stale.length) { await api('POST', '/nodes/trash', {data: {ids: stale}}); await api('POST', '/trash/empty') }
    await tab.goto(files)
    await tab.locator('.files-header-actions').getByRole('button', {name: 'New folder'}).click()
    await tab.getByLabel('Name', {exact: true}).fill('Owner-dev check')
    await tab.getByRole('button', {name: 'Create'}).click()
    await item('Owner-dev check').waitFor()
    await item('Owner-dev check').locator('.files-open').click()
    await tab.getByRole('navigation', {name: 'Folder path'}).getByText('Owner-dev check').waitFor()
    const folder = (await api('GET', '/nodes?parent=root')).items.find(i => i.name === 'Owner-dev check')
    const big = randomBytes(9 * 1024 * 1024 + 99)
    await tab.locator('input[type=file][multiple]').setInputFiles([
      {name: 'large.bin', mimeType: 'application/octet-stream', buffer: big},
      {name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('First version of the owner-dev notes.\n')},
    ])
    for (const name of ['large.bin', 'notes.txt']) {
      await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: name}).getByText('Uploaded to Owner-dev check').waitFor({timeout: 120_000})
    }
    await item('large.bin').waitFor()
    await tab.screenshot({path: '/evidence/files-folder.png'})
    const browserDownload = tab.waitForEvent('download')
    await rowAction('large.bin', 'Download')
    assert.equal(sha(await readFile(await (await browserDownload).path())), sha(big))
    pass('created and opened a folder, uploaded a multi-chunk and a text file, and downloaded the large file with an identical SHA-256')

    // Resumable transfer: stop after the first chunk, read the stored offset, and continue.
    const resumable = randomBytes(2 * CHUNK + 5)
    const begun = await api('POST', '/uploads', {data: {parent: folder.id, name: 'resumed.bin', size: resumable.length}, expected: 201})
    await api('PUT', `/upload?id=${begun.id}&offset=0&sha256=${sha(resumable.subarray(0, CHUNK))}`, {raw: resumable.subarray(0, CHUNK)})
    const status = await api('GET', `/upload?id=${begun.id}`)
    assert.equal(status.received, CHUNK)
    for (let offset = status.received; offset < resumable.length; offset += CHUNK) {
      const part = resumable.subarray(offset, offset + CHUNK)
      await api('PUT', `/upload?id=${begun.id}&offset=${offset}&sha256=${sha(part)}`, {raw: part})
    }
    const resumed = await api('POST', `/upload/complete?id=${begun.id}`, {expected: 201})
    assert.equal(sha(await download(resumed.id)), sha(resumable))
    pass('an interrupted upload resumed from the stored offset and completed with identical content')

    const nodes = (await api('GET', `/nodes?parent=${folder.id}`)).items
    const notes = nodes.find(i => i.name === 'notes.txt')
    await rowAction('notes.txt', 'Upload new version')
    await tab.locator('input.files-version-input').setInputFiles([{name: 'v2.txt', mimeType: 'text/plain', buffer: Buffer.from('Second version of the owner-dev notes.\n')}])
    await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: 'notes.txt'}).getByText('New version uploaded').waitFor({timeout: 60_000})
    await rowAction('notes.txt', 'Version history')
    const history = tab.getByRole('dialog', {name: 'Version history of “notes.txt”'})
    await history.getByText('Version 2 · Current').waitFor()
    await tab.screenshot({path: '/evidence/files-versions.png'})
    await history.getByRole('button', {name: 'Restore'}).click()
    await history.getByText('Version 3 · Current').waitFor()
    await history.getByRole('button', {name: 'Close'}).click()
    assert.equal((await download(notes.id)).toString(), 'First version of the owner-dev notes.\n')
    pass('uploaded a new version and restored the earlier version from version history')

    await rowAction('resumed.bin', 'Move to trash')
    await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'Trash'}).click()
    await rowAction('resumed.bin', 'Restore')
    await tab.getByText('Restored 1 item.').waitFor()
    pass('moved a file to the trash and restored it')

    await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'My files'}).click()
    const zip = tab.waitForEvent('download')
    await rowAction('Owner-dev check', 'Download as ZIP')
    const archive = await zip
    const bytes = await readFile(await archive.path())
    assert.equal(archive.suggestedFilename(), 'Owner-dev check.zip')
    assert.ok(bytes.subarray(0, 4).equals(Buffer.from('PK\x03\x04', 'latin1')) && bytes.includes(Buffer.from('Owner-dev check/large.bin')) && bytes.includes(big.subarray(0, 8192)))
    pass('downloaded the folder as a ZIP archive containing its files')

    const recipient = JSON.parse(await readFile('/check/recipient.json', 'utf8'))
    await rowAction('Owner-dev check', 'Share')
    const share = tab.getByRole('dialog', {name: 'Share “Owner-dev check”'})
    // Recipient discovery: people and groups are found by display name, never typed as identifiers.
    const choose = async (query, name) => {
      await share.getByLabel('Find a person or group').fill(query)
      await share.getByRole('list', {name: 'Matching recipients'}).getByRole('button', {name}).first().click()
    }
    const granted = share.getByRole('list', {name: 'People and groups with access'})
    await choose(recipient.displayName, new RegExp(`^${recipient.displayName}`))
    await share.getByLabel('Permission').selectOption('viewer')
    await share.getByRole('button', {name: 'Grant access'}).click()
    await share.getByText('Access granted.').waitFor()
    await granted.getByText(new RegExp(`^${recipient.displayName}`)).waitFor()
    await choose(recipient.groupName, new RegExp(recipient.groupName))
    await share.getByLabel('Permission').selectOption('editor')
    await share.getByRole('button', {name: 'Grant access'}).click()
    await share.getByText('Access granted.').waitFor()
    await granted.getByRole('combobox', {name: `Access for group ${recipient.groupName}`}).waitFor()
    assert.equal(await granted.getByRole('combobox', {name: `Access for group ${recipient.groupName}`}).inputValue(), 'editor')
    await tab.screenshot({path: '/evidence/files-share.png'})
    await share.getByRole('button', {name: 'Done'}).click()
    await save({folder: folder.id, big: sha(big), large: nodes.find(i => i.name === 'large.bin').id, notes: notes.id})
    assert.deepEqual(errors, [], 'no page errors')
    pass('shared the folder with an individual as viewer and with the files-review group as editor')
  } else if (phase === 'recipient') {
    const saved = await state()
    await tab.goto(`${files}/shared`)
    await tab.getByRole('list', {name: 'Items'}).locator('li', {hasText: 'Owner-dev check'}).getByText('Viewer').waitFor()
    await tab.goto(`${files}/folder/${saved.folder}`)
    await tab.getByText('View only').waitFor()
    await item('large.bin').waitFor()
    assert.equal(await tab.locator('.files-header-actions').getByRole('button', {name: 'Upload'}).count(), 0)
    await tab.screenshot({path: '/evidence/files-recipient.png'})
    assert.equal(sha(await download(saved.large)), saved.big)
    await api('POST', '/folders', {data: {parent: saved.folder, name: 'not allowed'}, expected: 403})
    pass('the recipient sees the folder in Shared with me, read-only, reads inherited content and cannot add to it')
  } else if (phase === 'member') {
    const saved = await state()
    const shared = (await api('GET', '/shared')).items
    assert.ok(shared.some(i => i.id === saved.folder && i.access === 'editor'), 'group grant visible')
    const added = await upload('from the group.txt', Buffer.from('Added by a files-review member.\n'), saved.folder)
    assert.equal(added.access, 'editor')
    await save({groupFile: added.id})
    pass('a current files-review member edits the folder through the inherited group grant')
  } else if (phase === 'unshare') {
    // The owner withdraws the individual share from the Share dialog.
    const recipient = JSON.parse(await readFile('/check/recipient.json', 'utf8'))
    await tab.goto(files)
    await rowAction('Owner-dev check', 'Share')
    const share = tab.getByRole('dialog', {name: 'Share “Owner-dev check”'})
    const remove = share.getByRole('button', {name: new RegExp(`^Remove ${recipient.displayName}`)})
    await remove.click()
    await share.getByText(new RegExp(`^Removed ${recipient.displayName}.*Their access ended immediately\\.$`)).waitFor()
    await remove.waitFor({state: 'detached'})
    await share.getByRole('button', {name: 'Done'}).click()
    pass('withdrew the individual share from the Share dialog')
  } else if (phase === 'withdrawn') {
    const saved = await state()
    await api('GET', `/node?id=${saved.folder}`, {expected: 404})
    await api('GET', `/content/chunk?id=${saved.large}&seq=0`, {expected: 404})
    assert.ok(!(await api('GET', '/shared')).items.some(i => i.id === saved.folder))
    pass('withdrawn access denies the next request')
  } else if (phase === 'quota') {
    const usage = await api('GET', '/usage')
    const refused = await context.request.fetch(origin + route + '/uploads', {method: 'POST', headers: {'X-FP-Organization': org, Origin: origin},
      data: {parent: 'root', name: 'over-quota.bin', size: usage.quota - usage.used + 1}})
    assert.equal(refused.status(), 507)
    assert.equal((await refused.json()).code, 'QUOTA_EXCEEDED')
    pass(`the operator quota (${usage.quota} bytes) is enforced before any content is stored`)
  } else if (phase === 'persisted') {
    const saved = await state()
    await tab.goto(`${files}/folder/${saved.folder}`)
    await item('large.bin').waitFor({timeout: 60_000})
    assert.equal(sha(await download(saved.large)), saved.big)
    assert.equal((await api('GET', `/revisions?id=${saved.notes}`)).items.length, 3)
    pass('folders, content and versions persisted across Files workload and storage provider restarts')
  } else if (phase === 'cleanup') {
    const saved = await state()
    await api('POST', '/nodes/trash', {data: {ids: [saved.folder]}})
    await api('POST', '/trash/empty')
    await api('GET', `/node?id=${saved.folder}`, {expected: 404})
    pass('removed the verification folder and its content')
  } else throw new Error('Unknown phase')
} catch (error) {
  if (tab) await tab.screenshot({path: `/evidence/failure-${phase}-${user}.png`}).catch(() => {})
  throw error
} finally {
  await browser.close()
}
