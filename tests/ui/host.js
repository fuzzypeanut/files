// Mount-context contract equivalent to the Shell's (components/shell/src/App.svelte), including the remount
// that the Shell performs when a module navigates to a new address.
import {mount} from '/main.js'

const organization = 'org-first'
const route = '/api/v1/plugins/org.fuzzypeanut.files'
let controller
let handle

class ApiError extends Error {
  constructor(status, code) { super(`HTTP ${status}`); this.status = status; this.code = code }
}

function requester(signal) {
  return async function request(path, options = {}) {
    if (signal.aborted) throw new DOMException('Application closed', 'AbortError')
    if (!path.startsWith('/') || path.startsWith('//') || path.includes('\\') ||
        path.split('?')[0].split('/').some(part => part === '..' || part === '.')) throw new TypeError('Invalid application path')
    const headers = new Headers(options.headers)
    headers.set('X-FP-Organization', organization)
    headers.set('Accept', 'application/json')
    if (options.body) headers.set('Content-Type', 'application/json')
    const response = await fetch(route + path, {...options, headers, credentials: 'same-origin', redirect: 'error', cache: 'no-store',
      signal: options.signal ? AbortSignal.any([options.signal, signal]) : signal})
    if (!response.ok) {
      const error = await response.json().catch(() => null)
      throw new ApiError(response.status, typeof error?.code === 'string' ? error.code : undefined)
    }
    return response.json()
  }
}

async function open(location) {
  controller?.abort()
  if (handle) await handle.unmount()
  document.querySelector('.fp-app-host').replaceChildren()
  controller = new AbortController()
  window.__location = location
  handle = await mount(document.querySelector('.fp-app-host'), {
    organization, route, location, user: Object.freeze({actorId: 'bffffa2f-48e8-4113-9d7c-d0c24c34b64e'}), signal: controller.signal,
    navigate: path => { if (controller.signal.aborted) return false; window.__navigations = (window.__navigations ?? 0) + 1; queueMicrotask(() => open(path)); return true },
    request: requester(controller.signal),
    // Test-only projection of the signed editor point. Apply changes without remounting Files.
    actions: {subscribeProviders(point, listener) {
      if (point !== 'org.fuzzypeanut.files.office-editors') throw new Error('Unknown editor point')
      // A list that the test sets is newer than the first answer, however late that one arrives.
      let current = false
      const update = ids => { current = true; listener(Object.freeze(ids)) }
      window.__editors = update
      fetch('/providers.json', {cache: 'no-store'}).then(r => r.json()).then(ids => {
        if (window.__editors === update && !current) update(ids)
      })
      return () => { if (window.__editors === update) delete window.__editors }
    }},
  })
  document.documentElement.dataset.mounted = 'true'
}

window.__csp = []
document.addEventListener('securitypolicyviolation', event => window.__csp.push(`${event.violatedDirective} ${event.blockedURI}`))
await open('/')
window.__unmount = async () => { controller.abort(); await handle.unmount() }
