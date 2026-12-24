// Chromium through the real signed Shell: native enrollment and sign-in, then Files mounted from the
// Registry-verified module against the controller-deployed workload and a disposable TLS S3-compatible server.
import assert from 'node:assert/strict'
import {createHash, createHmac, randomBytes, randomUUID} from 'node:crypto'
import {readFile, writeFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const origin = process.env.FILES_APP_ORIGIN
const admin = process.env.FILES_ADMIN_ORIGIN
const organization = process.env.FILES_ORGANIZATION
assert.ok(origin && organization, 'Supply the isolated Shell origin and organization')
const app = origin + '/apps/' + encodeURIComponent(organization) + '/org.fuzzypeanut.files'
const route = '/api/v1/plugins/org.fuzzypeanut.files'
const shots = '/evidence'
const phase = process.argv[2]
const pass = text => console.log('PASS ' + text)

function totp(input) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = input.toUpperCase().replace(/[^A-Z2-7]/g, '').split('').map(c => alphabet.indexOf(c).toString(2).padStart(5, '0')).join('')
  const secret = Buffer.from((bits.match(/.{8}/g) || []).map(value => parseInt(value, 2)))
  const time = Buffer.alloc(8)
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)))
  const hash = createHmac('sha1', secret).update(time).digest()
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, '0')
}
// Each authenticator code is accepted once; wait for the next interval.
async function freshCode(key) {
  await new Promise(resolve => setTimeout(resolve, 30_000 - Date.now() % 30_000 + 500))
  return totp(key)
}

const args = ['--no-sandbox']
if (process.env.FILES_APP_ADDRESS) args.push('--host-resolver-rules=MAP ' + new URL(origin).hostname + ' ' + process.env.FILES_APP_ADDRESS)
const browser = await chromium.launch({args})
const failures = []
const external = []
try {
  const session = '/state/session-' + new URL(origin).port + '.json'
  const fresh = phase === 'enroll' || phase === 'signin'
  const context = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900}, reducedMotion: 'reduce',
    storageState: fresh ? undefined : session})
  await context.addInitScript(() => {
    window.__csp = []
    document.addEventListener('securitypolicyviolation', event => window.__csp.push(event.violatedDirective + ' ' + event.blockedURI))
  })
  const tab = await context.newPage()
  tab.setDefaultTimeout(20000)
  tab.on('pageerror', error => failures.push(error.message))
  tab.on('request', request => {
    const url = new URL(request.url())
    if (!['blob:', 'data:'].includes(url.protocol) && url.origin !== origin && url.origin !== admin) external.push(request.url())
  })
  const item = name => tab.getByRole('list', {name: 'Items'}).locator('li', {has: tab.locator('.files-name', {hasText: name})})
  const sha = data => createHash('sha256').update(data).digest('hex')
  const finish = async () => {
    assert.deepEqual(failures, [], 'no page errors')
    assert.deepEqual(external, [], 'the browser contacted only the Shell')
    assert.deepEqual(await tab.evaluate(() => window.__csp), [], 'no Content-Security-Policy violations')
  }

  if (phase === 'enroll') {
    const anonymous = await context.request.get(origin + route + '/usage', {headers: {'X-FP-Organization': organization}})
    assert.equal(anonymous.status(), 401)
    const login = 'files-qualification-owner'
    const password = 'Files qualification ' + randomUUID()
    await tab.goto(admin)
    await tab.getByRole('button', {name: 'Use an enrollment invitation'}).click()
    await tab.getByLabel('Invitation code', {exact: true}).fill((await readFile('/state/enrollment-invitation', 'utf8')).trim())
    await tab.getByRole('button', {name: 'Open invitation'}).click()
    await tab.getByText('Enter the setup key manually', {exact: true}).click()
    const key = await tab.getByLabel('Authenticator setup key').inputValue()
    await tab.getByLabel('Choose a sign-in name').fill(login)
    await tab.getByLabel('Choose a password').fill(password)
    // Generate the code early in a fresh 30-second window so slow submission under load stays inside it.
    if (Date.now() % 30000 > 10000) await new Promise(resolve => setTimeout(resolve, 30000 - Date.now() % 30000 + 500))
    await tab.getByLabel('Authenticator verification code').fill(totp(key))
    await tab.getByRole('checkbox', {name: 'I saved the recovery codes'}).check()
    await tab.getByRole('button', {name: 'Finish enrollment'}).click()
    await tab.getByText('Enrollment complete.', {exact: false}).waitFor()
    await writeFile('/state/account.json', JSON.stringify({login, password, key}), {mode: 0o600})
    pass('native enrollment through the administrative Shell with password and authenticator')
  }
  if (phase === 'enroll' || phase === 'signin') {
    const account = JSON.parse(await readFile('/state/account.json', 'utf8'))
    const signedIn = await context.request.post(origin + '/api/v1/auth/local/login', {headers: {Origin: origin},
      data: {login: account.login, password: account.password, code: await freshCode(account.key)}})
    assert.equal(signedIn.status(), 200, await signedIn.text())
    await writeFile(session, JSON.stringify(await context.storageState()), {mode: 0o600})
    pass('signed in to the workspace Shell with password and a fresh authenticator code')
  } else if (phase === 'files') {
    await tab.goto(app)
    await tab.getByRole('heading', {name: 'Nothing here yet'}).waitFor({timeout: 30000})
    await tab.locator('.files-header-actions').getByRole('button', {name: 'New folder'}).click()
    await tab.getByLabel('Name', {exact: true}).fill('Signed folder')
    await tab.getByRole('button', {name: 'Create'}).click()
    await item('Signed folder').waitFor()
    const content = randomBytes(9 * 1024 * 1024 + 77)
    await writeFile('/state/signed.sha256', sha(content))
    await tab.locator('input[type=file][multiple]').setInputFiles([
      {name: 'signed.bin', mimeType: 'application/octet-stream', buffer: content},
      {name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('Notes stored through the signed Files installation.\n')},
    ])
    for (const name of ['signed.bin', 'notes.txt']) {
      await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: name}).getByText('Uploaded to My files').waitFor({timeout: 120000})
    }
    await item('signed.bin').waitFor()
    await tab.screenshot({path: `${shots}/signed-01-files.png`})
    pass('Files mounted in the signed Shell; a folder was created and a multi-chunk file and a text file were uploaded through the Gateway')

    await item('notes.txt').locator('.files-open').click()
    await tab.getByRole('dialog', {name: 'Preview of notes.txt'}).locator('pre', {hasText: 'signed Files installation'}).waitFor()
    await tab.getByRole('button', {name: 'Close preview'}).click()
    const download = tab.waitForEvent('download')
    await tab.getByRole('button', {name: 'Actions for signed.bin'}).click()
    await tab.getByRole('menuitem', {name: 'Download'}).click()
    assert.equal(sha(await readFile(await (await download).path())), sha(content))
    pass('text preview and a verified download with an identical SHA-256 through the signed Shell')

    await tab.getByRole('button', {name: 'Actions for notes.txt'}).click()
    await tab.getByRole('menuitem', {name: 'Move', exact: true}).click()
    const picker = tab.getByRole('dialog', {name: 'Move “notes.txt”'})
    await picker.getByRole('button', {name: 'Signed folder'}).click()
    await picker.getByRole('navigation', {name: 'Destination path'}).getByRole('button', {name: 'Signed folder'}).waitFor()
    await picker.getByRole('button', {name: 'Move here'}).click()
    await tab.getByText('Moved 1 item.').waitFor()
    await item('Signed folder').locator('.files-open').click()
    await item('notes.txt').waitFor()
    await tab.getByRole('button', {name: 'Actions for notes.txt'}).click()
    await tab.getByRole('menuitem', {name: 'Move to trash'}).click()
    await tab.getByText('Moved 1 item to the trash.', {exact: true}).waitFor()
    await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'Trash'}).click()
    await tab.getByRole('button', {name: 'Actions for notes.txt'}).click()
    await tab.getByRole('menuitem', {name: 'Restore'}).click()
    await tab.getByText('Restored 1 item.').waitFor()
    pass('move into a folder, trash and restore through the signed Shell')

    await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'My files'}).click()
    await item('Signed folder').locator('.files-open').click()
    await item('notes.txt').waitFor()
    await tab.getByRole('button', {name: 'Actions for notes.txt'}).click()
    await tab.getByRole('menuitem', {name: 'Upload new version'}).click()
    await tab.locator('input.files-version-input').setInputFiles([{name: 'v2.txt', mimeType: 'text/plain', buffer: Buffer.from('Second version through the signed Shell.\n')}])
    await tab.getByRole('region', {name: 'Uploads'}).locator('li', {hasText: 'notes.txt'}).getByText('New version uploaded').waitFor({timeout: 60000})
    await tab.getByRole('button', {name: 'Actions for notes.txt'}).click()
    await tab.getByRole('menuitem', {name: 'Version history'}).click()
    const history = tab.getByRole('dialog', {name: 'Version history of “notes.txt”'})
    await history.getByText('Version 2 · Current').waitFor()
    await history.getByRole('button', {name: 'Restore'}).click()
    await history.getByText('Version 3 · Current').waitFor()
    await history.getByRole('button', {name: 'Close'}).click()
    await tab.getByRole('navigation', {name: 'Folder path'}).getByRole('button', {name: 'My files'}).click()
    const zip = tab.waitForEvent('download')
    await tab.getByRole('button', {name: 'Actions for Signed folder'}).click()
    await tab.getByRole('menuitem', {name: 'Download as ZIP'}).click()
    const archive = await zip
    assert.equal(archive.suggestedFilename(), 'Signed folder.zip')
    const bytes = await readFile(await archive.path())
    assert.ok(bytes.subarray(0, 4).equals(Buffer.from('PK\x03\x04', 'latin1')) && bytes.includes(Buffer.from('Signed folder/notes.txt')))
    pass('version upload, history and restore, and a folder ZIP download through the signed Shell')

    await tab.getByRole('navigation', {name: 'File views'}).getByRole('button', {name: 'My files'}).click()
    await item('signed.bin').waitFor()
    await tab.setViewportSize({width: 390, height: 844})
    await tab.waitForTimeout(500)
    assert.equal(await tab.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false, 'no horizontal scrolling at 390 px')
    await tab.screenshot({path: `${shots}/signed-02-narrow.png`})
    pass('narrow layout at 390 px without horizontal scrolling')
    await finish()
  } else if (phase === 'persisted') {
    // Right after a workload replacement the Shell may briefly report the application unavailable; reload until it mounts.
    for (let attempt = 0; ; attempt++) {
      await tab.goto(app)
      try { await item('signed.bin').waitFor({timeout: 15000}); break } catch (error) { if (attempt >= 6) throw error }
    }
    const download = tab.waitForEvent('download')
    await tab.getByRole('button', {name: 'Actions for signed.bin'}).click()
    await tab.getByRole('menuitem', {name: 'Download'}).click()
    assert.equal(sha(await readFile(await (await download).path())), (await readFile('/state/signed.sha256', 'utf8')).trim())
    await item('Signed folder').locator('.files-open').click()
    await item('notes.txt').waitFor({timeout: 60000})
    await tab.reload()
    await item('notes.txt').waitFor({timeout: 60000})
    await finish()
    pass('folders, files and content persisted across workload replacement and Shell reload with identical content')
  } else if (phase === 'denied') {
    const denied = await context.request.get(origin + route + '/usage', {headers: {'X-FP-Organization': organization}})
    assert.ok([403, 404].includes(denied.status()), 'route denied for an organization without Files access: ' + denied.status())
    pass('signed Files route denied in an organization where the account has no Files entitlement')
  } else throw new Error('Use enroll, signin, files, persisted or denied')
} catch (error) {
  for (const page of browser.contexts().flatMap(c => c.pages())) await page.screenshot({path: `${shots}/failure-${phase}.png`}).catch(() => {})
  throw error
} finally {
  await browser.close()
}
