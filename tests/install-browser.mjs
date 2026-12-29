// Run by tests/install.sh in the platform's browser test image, after the platform's own `suite-browser.mjs enroll`
// enrolled the first administrator (/state/account.json, /state/session.json). With /state/install.json (the
// test-only values tools/release.sh dry-run wrote) and /state/storage-credential.json (the installation's
// object-storage credential), the administrator, in the Administrative Shell only:
//   1. adds Files' local directory source, trusted by its index key fingerprint;
//   2. trusts the publisher key for the org.fuzzypeanut namespace, by its fingerprint;
//   3. disables and uninstalls the installer's own Files with its data kept (Manage plugins);
//   4. installs this release with one confirmation, entering the storage credentials and allowing members to use it,
//      and waits until it is installed.
// Then, in the workspace Shell: Files' route answers through the Gateway, stores a folder in its provisioned database
// and a file in object storage and reads both back, and its signed module mounts and lists the folder.
// Adapted from the Rust plugin template's tests/install-browser.mjs.
import assert from 'node:assert/strict'
import {createHash, createHmac, randomBytes, randomUUID} from 'node:crypto'
import {readFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const origin = process.env.FP_APP_ORIGIN
const admin = process.env.FP_ADMIN_ORIGIN
const organization = process.env.FP_ORGANIZATION
const plugin = JSON.parse(await readFile('/state/install.json', 'utf8'))
const account = JSON.parse(await readFile('/state/account.json', 'utf8'))
const storageCredential = await readFile('/state/storage-credential.json', 'utf8')
const pass = text => console.log('PASS ' + text)
assert.equal(plugin.pluginId, 'org.fuzzypeanut.files')

// Chromium aborts a navigation with ERR_NETWORK_CHANGED while Docker attaches containers on the test host.
async function open(page, url) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await page.goto(url)
    } catch (error) {
      if (attempt >= 5 || !String(error?.message).includes('net::ERR_NETWORK_CHANGED')) throw error
      await new Promise(resolve => setTimeout(resolve, 2000))
    }
  }
}
function totp(input) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = input.toUpperCase().replace(/[^A-Z2-7]/g, '').split('').map(c => alphabet.indexOf(c).toString(2).padStart(5, '0')).join('')
  const secret = Buffer.from((bits.match(/.{8}/g) || []).map(value => parseInt(value, 2)))
  const time = Buffer.alloc(8)
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)))
  const hash = createHmac('sha1', secret).update(time).digest()
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, '0')
}
// Each authenticator code is accepted once; enrollment used the current one, so wait for the next interval.
async function freshCode(key) {
  await new Promise(resolve => setTimeout(resolve, 30_000 - Date.now() % 30_000 + 500))
  return totp(key)
}

// Use the same installed artifact on both origins. Keep the existing
// administration and member contexts separate throughout the exercise.
async function exerciseSettings(shell, call) {
  const trash = plugin.pluginId + '.trash-days'
  const endpoint = level => admin + '/api/v1/admin/application-settings/' + level + '/' + plugin.pluginId
  // A page without the button looks the same after a failed call, a refusal and a check that was too slow.
  const lists = []
  const listed = request => /\/api\/v1\/admin\/application-settings\/(server|organization)$/.test(new URL(request.url()).pathname)
  shell.on('response', response => {
    if (listed(response)) lists.push(response.text().catch(String).then(body => `${response.status()} ${response.url()} ${body}`))
  })
  shell.on('requestfailed', request => { if (listed(request)) lists.push(`${request.failure()?.errorText} ${request.url()}`) })
  const selectPolicy = async (region, title) => {
    try {
      await shell.getByRole('region', {name: region, exact: true}).getByRole('button', {name: title, exact: true}).click()
    } catch (error) {
      console.log(`FAIL no button ${title} in ${region}. The page read these lists:\n` + (await Promise.all(lists)).join('\n'))
      throw error
    }
    const dialog = shell.getByRole('dialog', {name: title, exact: true})
    await dialog.getByRole('combobox', {name: 'Setting', exact: true}).selectOption(trash)
    return dialog
  }
  const submit = async (dialog, level, status, name = 'Save application setting') => {
    const response = shell.waitForResponse(r => r.url() === endpoint(level) && r.request().method() === 'PUT')
    await dialog.getByRole('button', {name, exact: true}).click()
    const result = await response
    assert.equal(result.status(), status, level + ' settings save')
    if (status === 409) {
      const {code, members, items, graceDays} = await result.json()
      assert.deepEqual({code, members, items, graceDays},
        {code: 'DELETION_CONFIRMATION_REQUIRED', members: 1, items: 1, graceDays: 7})
    }
    if (status === 200) await dialog.getByText('Application setting saved.', {exact: true}).waitFor()
  }

  await shell.getByRole('navigation', {name: 'Workspace'}).getByRole('button', {name: 'Server settings', exact: true}).click()
  const server = await selectPolicy('Application settings', 'Files settings')
  await server.getByLabel('Minimum').fill('4')
  await submit(server, 'server', 200)
  await server.getByRole('button', {name: 'Close', exact: true}).click()
  const folder = await call('POST', '/folders', {parent: 'root', name: 'Retention review ' + randomUUID()}, [201])
  await call('POST', '/nodes/trash', {ids: [folder.id]})
  const local = await selectPolicy('Workspace application defaults', 'Files defaults')
  await local.getByText('Minimum from Server · 4', {exact: true}).waitFor()
  await local.getByLabel('Maximum').fill('7')
  await submit(local, 'organization', 409)
  const warning = local.getByRole('alert')
  await warning.waitFor()
  assert.equal((await warning.innerText()).replace(/\s+/gu, ' ').trim(),
    'This change could delete content sooner for 1 member. It affects 1 item. The new limit cannot delete content for 7 days.')
  assert.equal((await call('GET', '/settings/effective')).values[trash].value, 30)
  await submit(local, 'organization', 200, 'Confirm earlier deletion')
  await local.getByRole('button', {name: 'Close', exact: true}).click()

  const current = (await call('GET', '/settings/effective')).values
  assert.deepEqual(current[trash], {min: 4, minSource: 'server', max: 7, maxSource: 'organization',
    value: 7, valueSource: 'organization'})
  const listing = await call('GET', '/trash')
  assert.ok(listing.items.some(item => item.id === folder.id))
  assert.ok((await call('GET', '/retention')).noticeUntil)
  const actor = (await readFile('/state/actor', 'utf8')).trim()
  const response = await shell.request.get(admin + '/api/v1/admin/application-diagnosis/' + actor + '/' + plugin.pluginId,
    {headers: {Origin: admin, 'X-FP-Organization': organization}})
  assert.equal(response.status(), 200)
  const {diagnosis} = await response.json()
  assert.deepEqual(diagnosis.values, {...current,
    [plugin.pluginId + '.member-quota']: {private: true, set: false},
    [plugin.pluginId + '.external-folders']: {private: true, set: false}})
  pass('the signed application required a live deletion review, preserved the folder and reported the applied settings')
}

const browser = await chromium.launch({args: ['--no-sandbox']})
const failures = []
try {
  const shellContext = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900}, reducedMotion: 'reduce'})
  const shell = await shellContext.newPage()
  shell.setDefaultTimeout(30000)
  shell.on('pageerror', error => failures.push(error.message))
  await open(shell, admin)
  await shell.getByLabel('Sign-in name').fill(account.login)
  await shell.getByLabel('Password', {exact: true}).fill(account.password)
  await shell.getByLabel('Verification code').fill(await freshCode(account.key))
  const signedIn = shell.waitForResponse(response => response.url().endsWith('/api/v1/auth/local/login'))
  await shell.getByRole('button', {name: 'Sign in', exact: true}).click()
  assert.equal((await signedIn).status(), 200)
  const nav = shell.getByRole('navigation', {name: 'Workspace'})
  const organizations = nav.getByRole('combobox', {name: 'Organization'})
  if (await organizations.count()) await organizations.selectOption(organization)

  await nav.getByRole('button', {name: 'Sources', exact: true}).click()
  await shell.getByLabel('Source name').fill(plugin.source)
  await shell.getByLabel('Source address').fill(`file:///sources/${plugin.source}/`)
  await shell.getByLabel('Index key fingerprint (SHA-256)').fill(plugin.indexFingerprint)
  await shell.keyboard.press('Enter')
  const sourceDialog = shell.getByRole('dialog', {name: 'Add source'})
  await sourceDialog.getByText(plugin.indexFingerprint, {exact: true}).waitFor()
  await sourceDialog.getByRole('button', {name: 'Confirm source change'}).click()
  await shell.getByRole('status').filter({hasText: `Added source ${plugin.source}.`}).waitFor()
  pass(`the Administrative Shell added the source ${plugin.source}, trusted by its index key fingerprint`)

  await nav.getByRole('button', {name: 'Publishers', exact: true}).click()
  await shell.getByLabel('Key ID').fill(plugin.keyId)
  await shell.getByLabel('Publisher', {exact: true}).fill(plugin.publisher)
  await shell.getByLabel('Namespace').fill(plugin.namespace)
  await shell.getByLabel('Public key (Ed25519, base64url)').fill(plugin.publisherKey)
  await shell.getByLabel('Key fingerprint (SHA-256)').fill(plugin.publisherFingerprint)
  await shell.getByRole('button', {name: 'Review publisher'}).click()
  const trustDialog = shell.getByRole('dialog', {name: 'Trust publisher'})
  await trustDialog.getByText(plugin.publisherFingerprint, {exact: true}).waitFor()
  await trustDialog.getByRole('checkbox').check()
  await trustDialog.getByRole('button', {name: 'Trust publisher'}).click()
  await shell.getByRole('status').filter({hasText: `Trusted ${plugin.publisher} for ${plugin.namespace}.`}).waitFor()
  pass(`the Administrative Shell trusted the publisher key ${plugin.keyId} for ${plugin.namespace} by its fingerprint`)

  // The installer's own Files: disabled, then uninstalled with its data kept, in Manage plugins. Until the controller
  // has removed the workload the Registry reports the uninstall's cleanup as pending; a view that did not load is
  // opened again.
  await nav.getByRole('button', {name: 'Manage plugins', exact: true}).click()
  await shell.getByRole('button', {name: `Disable ${plugin.name}`, exact: true}).click()
  await shell.getByRole('dialog', {name: 'Disable plugin'}).getByRole('button', {name: 'Confirm plugin disablement'}).click()
  await shell.getByText(`Disabled ${plugin.name}.`, {exact: true}).waitFor()
  await shell.getByRole('button', {name: `Uninstall ${plugin.pluginId}`, exact: true}).click()
  const uninstallDialog = shell.getByRole('dialog', {name: 'Uninstall plugin and keep its data'})
  const uncertain = uninstallDialog.getByText('Uninstall could not be confirmed. Retry to check the same request.', {exact: true})
  const rejected = shell.getByText('Uninstall was rejected. Review the current plugin status.', {exact: true})
  async function confirmUninstall() {
    const [request] = await Promise.all([
      shell.waitForRequest(r => r.method() === 'PUT' && r.url() === `${admin}/api/v1/admin/plugins/uninstall`),
      uninstallDialog.getByRole('button', {name: 'Confirm uninstall', exact: true}).click()
    ])
    const headers = request.headers()
    assert.equal(headers['x-fp-organization'], organization)
    assert.deepEqual(request.postDataJSON(), {pluginId: plugin.pluginId})
    assert.ok(headers['idempotency-key'] && headers['if-match'])
    return {key: headers['idempotency-key'], generation: headers['if-match']}
  }
  const original = await confirmUninstall()
  let retried = false
  const uninstalled = shell.getByRole('table', {name: 'Disabled and uninstalled plugins'}).getByRole('row').filter({hasText: plugin.pluginId})
  const deadline = Date.now() + 600_000
  while (!await uninstalled.getByText('Uninstalled, data retained', {exact: true}).count()) {
    if (Date.now() >= deadline) {
      await shell.screenshot({path: '/evidence/uninstall.png'})
      throw new Error('The installer\'s Files was not uninstalled. Manage plugins shows: ' + await shell.locator('body').innerText())
    }
    await new Promise(resolve => setTimeout(resolve, 3000))
    assert.equal(await rejected.isVisible(), false, 'uninstall rejected')
    if (await uncertain.isVisible()) {
      // Only the still-open dialog holds the command whose acknowledgement was lost.
      assert.equal(retried, false, 'uninstall still unconfirmed after replay')
      retried = true
      assert.deepEqual(await confirmUninstall(), original, 'uninstall retry changed the key or generation')
      console.log('NOTE Replayed the original uninstall request after an unconfirmed response.')
      continue
    }
    const check = uninstalled.getByRole('button', {name: `Check uninstall for ${plugin.pluginId}`, exact: true})
    if (await check.count()) await check.click()
    else if (!await uninstalled.count()) {
      await nav.getByRole('button', {name: 'Available plugins', exact: true}).click()
      await nav.getByRole('button', {name: 'Manage plugins', exact: true}).click()
    }
  }
  pass('the installer\'s own Files was disabled and uninstalled with its data kept in the Administrative Shell')

  await nav.getByRole('button', {name: 'Available plugins', exact: true}).click()
  // The installer's local source offers its own Files too; this release is the row of this source.
  const install = shell.getByRole('table', {name: 'Available plugins'}).getByRole('row').filter({hasText: ` · ${plugin.source}`})
    .getByRole('button', {name: `Install ${plugin.name} ${plugin.version}`, exact: true})
  try {
    await install.waitFor({timeout: 180_000})
  } finally {
    await shell.screenshot({path: '/evidence/available.png'})
  }
  await install.click()
  const dialog = shell.getByRole('dialog', {name: 'Review plugin installation'})
  const architecture = dialog.getByLabel('Architecture')
  if (await architecture.count()) await architecture.selectOption(plugin.architecture)
  await dialog.getByText(`${plugin.pluginId}.workspace`, {exact: true}).waitFor({timeout: 120_000})
  await dialog.getByLabel('files-storage-credential', {exact: true}).fill(storageCredential.trim())
  // No external storage destinations are approved, so no credentials for them.
  await dialog.getByLabel('files-external-storage-credential', {exact: true}).fill('{}')
  await dialog.getByLabel('Allow the signed frontend to run in the application Shell').check()
  const members = dialog.getByLabel(`Allow members to open ${plugin.name}`)
  if (await members.count()) {
    await members.check()
    // The members' group, not the optional administration route's "Group allowed to use" choice, which stays unset.
    await dialog.locator('label').filter({hasText: /^Group\b/}).filter({hasNotText: 'allowed to use'})
      .locator('select').selectOption('members')
  }
  await dialog.getByRole('button', {name: 'Confirm installation'}).click()
  await dialog.waitFor({state: 'hidden'})
  // The newest request comes first; the installer's own request for Files is listed too.
  const row = shell.getByRole('table', {name: 'Installation progress'}).getByRole('row')
    .filter({hasText: plugin.pluginId}).filter({hasText: plugin.version}).first()
  try {
    await row.getByText('Installed').waitFor({timeout: 600_000})
  } finally {
    await shell.screenshot({path: '/evidence/install.png'})
  }
  pass(`one confirmation installed ${plugin.pluginId} ${plugin.version} for ${plugin.architecture}: fetched, verified, admitted, provisioned, enrolled and activated by the platform`)

  const context = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900},
    reducedMotion: 'reduce', storageState: '/state/session.json'})
  const headers = method => ({'X-FP-Organization': organization, Origin: origin,
    ...(method === 'GET' ? {} : {'Idempotency-Key': randomUUID()})})
  const call = async (method, path, data, statuses = [200]) => {
    const response = await context.request.fetch(`${origin}/api/v1/plugins/${plugin.pluginId}${path}`, {method, data, headers: headers(method)})
    assert.ok(statuses.includes(response.status()), `${method} ${path}: ${response.status()} ${await response.text()}`)
    return response.json()
  }
  const name = 'Installed from a signed source ' + randomUUID().slice(0, 8)
  const folder = await call('POST', '/folders', {parent: 'root', name}, [200, 201])
  const content = randomBytes(64 * 1024)
  const digest = createHash('sha256').update(content).digest('hex')
  const upload = await call('POST', '/uploads', {parent: folder.id, name: 'release.bin', size: content.length}, [200, 201])
  const stored = await context.request.fetch(`${origin}/api/v1/plugins/${plugin.pluginId}/upload?id=${upload.id}&offset=0&sha256=${digest}`,
    {method: 'PUT', data: content, headers: {...headers('PUT'), 'Content-Type': 'application/octet-stream'}})
  assert.ok(stored.ok(), `chunk upload: ${stored.status()} ${await stored.text()}`)
  const file = await call('POST', `/upload/complete?id=${upload.id}`, undefined, [200, 201])
  assert.equal((await call('GET', `/node?id=${folder.id}`)).name, name)
  const chunk = await call('GET', `/content/chunk?id=${file.id}&seq=0`)
  assert.equal(createHash('sha256').update(Buffer.from(chunk.data, 'base64')).digest('hex'), digest)
  pass('the Files route answered through the Gateway after Authorization allowed the member: a folder in its provisioned database and a 64 KiB file in object storage read back identically')

  await exerciseSettings(shell, call)
  await shellContext.close()

  const tab = await context.newPage()
  tab.setDefaultTimeout(30000)
  tab.on('pageerror', error => failures.push(error.message))
  const loaded = tab.waitForResponse(response => response.url().includes(`/api/v1/plugins/${plugin.pluginId}/`) && response.ok(), {timeout: 60000})
  await open(tab, `${origin}/apps/${encodeURIComponent(organization)}/${plugin.pluginId}`)
  await loaded
  try {
    await tab.getByRole('heading', {name: 'My files', level: 1}).waitFor()
    await tab.getByRole('list', {name: 'Items', exact: true}).getByText(name, {exact: true}).first().waitFor()
  } finally {
    await tab.screenshot({path: '/evidence/application.png'})
  }
  pass('the signed Files module mounted in the workspace Shell and listed the folder from its route')
  await tab.getByRole('button', {name: 'Review limits'}).click()
  const settings = tab.getByRole('dialog', {name: 'Files settings'})
  await settings.getByText('Server minimum 4. Organization maximum 7. Effective setting 7 (your organization).', {exact: true}).waitFor()
  // At the upper bound the number stays 7. Only the source reveals whether
  // the member chose that value or follows the administrator's maximum.
  const trash = plugin.pluginId + '.trash-days'
  const save = settings.getByRole('button', {name: 'Save settings', exact: true})
  await settings.getByLabel('Delete items in the trash after (days)').fill('7')
  await save.click()
  await settings.getByText('Effective setting 7 (your choice).').waitFor()
  assert.equal((await call('GET', '/settings/personal')).values[trash], 7)
  assert.equal((await call('GET', '/settings/effective')).values[trash].valueSource, 'personal')
  await settings.getByRole('checkbox', {name: 'Use the default trash period (7 days)'}).check()
  await save.click()
  await settings.getByText('Effective setting 7 (your organization).').waitFor()
  assert.equal(Object.hasOwn((await call('GET', '/settings/personal')).values, trash), false)
  const inherited = (await call('GET', '/settings/effective')).values[trash]
  assert.equal(inherited.value, 7)
  assert.equal(inherited.valueSource, 'organization')
  pass('the signed workspace distinguished a personal choice from the same organization maximum after reset')
  await context.close()
  assert.deepEqual(failures, [], 'no page errors')
} finally {
  await browser.close()
}
