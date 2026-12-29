import test from 'node:test'
import assert from 'node:assert/strict'
import {EventEmitter} from 'node:events'
import {settingsLists} from './settings-lists.mjs'

const lists = 'https://admin.example/api/v1/admin/application-settings/'
const answer = (url, status, json) => ({url: () => url, status: () => status, json})

test('a report names each answer, without its other content', async () => {
  const page = new EventEmitter()
  const report = settingsLists(page)
  assert.equal(await report(), 'none')
  page.emit('response', answer(lists + 'organization', 503, async () => JSON.parse('')))
  page.emit('response', answer(lists + 'server', 200, async () =>
    ({applications: [{id: 'org.example.files', label: 'Private label'}], unavailable: true, other: 'private'})))
  page.emit('response', answer(lists + 'server/org.example.files', 200, async () => assert.fail('not a list')))
  page.emit('requestfailed', {url: () => lists + 'server', failure: () => ({errorText: 'net::ERR_FAILED'})})
  assert.equal(await report(), 'organization 503 no list\n' +
    'server 200 applications: org.example.files; incomplete: true\nserver failed net::ERR_FAILED')
})

test('an answer whose body never arrives does not hold the report', {timeout: 5000}, async () => {
  const page = new EventEmitter()
  const report = settingsLists(page, 50)
  page.emit('response', answer(lists + 'organization', 200, () => new Promise(() => {})))
  page.emit('response', answer(lists + 'server', 200, async () => ({applications: [], unavailable: false})))
  assert.equal(await report(), 'organization 200 the body did not arrive\nserver 200 applications: none; incomplete: false')
})
