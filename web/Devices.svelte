<script lang="ts">
  // PRD 0048: connected devices for WebDAV. A credential reaches the member's own files (My files) through the
  // Gateway's /dav/webdav/ and is issued after fresh sign-in verification, as in Contacts and Calendar.
  import {onMount} from 'svelte'
  import {Smartphone} from '@lucide/svelte'
  import type {Context} from './types'

  type Device = {id: string; name: string; createdAt: string}
  type Credential = {id: string; password: string}

  let {context}: {context: Context} = $props()
  const id = $props.id()
  let enabled = $state(false)
  let element: HTMLDialogElement | undefined = $state()
  let busy = $state(false)
  let error = $state('')
  let devices = $state<Device[]>([])
  let credential = $state<Credential>()
  let revoking = $state<Device>()
  let name = $state('')
  let login = $state('')
  let password = $state('')
  let code = $state('')
  const url = window.location.origin + '/dav/webdav/'

  async function request<T>(path: string, body: object): Promise<T> {
    const response = await fetch(path, {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body),
      credentials: 'same-origin', cache: 'no-store', redirect: 'error', signal: context.signal})
    if (!response.ok) throw new Error('Device request failed')
    return response.json()
  }

  async function work(operation: () => Promise<void>, message: string) {
    if (busy) return
    busy = true
    error = ''
    try { await operation() } catch { if (!context.signal.aborted) error = message } finally { busy = false }
  }

  async function load() {
    devices = (await request<{items: Device[]}>('/api/v1/devices', {organization: context.organization, protocol: 'webdav'})).items
  }

  async function issue() {
    const data = {organization: context.organization, protocol: 'webdav', name, books: ['personal'], login, password, code}
    password = ''
    code = ''
    credential = await request<Credential>('/api/v1/auth/local/devices', data)
    name = ''
    await load()
  }

  async function revoke() {
    if (!revoking) return
    await request('/api/v1/devices', {organization: context.organization, protocol: 'webdav', revoke: revoking.id})
    revoking = undefined
    await load()
  }

  function open() {
    element?.showModal()
    void work(load, 'Connected devices could not be loaded.')
  }

  function closed() {
    credential = undefined
    revoking = undefined
    password = ''
    code = ''
    error = ''
  }

  onMount(() => {
    void fetch('/api/v1/auth/methods', {credentials: 'same-origin', cache: 'no-store', redirect: 'error', signal: context.signal})
      .then(response => response.ok ? response.json() : {})
      .then((methods: {webdav?: boolean; local?: boolean}) => { enabled = methods.webdav === true && methods.local === true })
      .catch(() => {})
  })
</script>

{#if enabled}
  <button type="button" class="files-settings-button" onclick={open}><Smartphone size={17}/> Connected devices</button>
  <dialog bind:this={element} class="files-settings files-devices" aria-labelledby="{id}-title" onclose={closed}>
    <h2 id="{id}-title">Connected devices</h2>
    {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
    {#if credential}
      <p class="files-notice" role="status">Save this application password now. It is shown once.</p>
      <p>In your file manager or sync app, add a WebDAV connection with these settings. It reaches My files.</p>
      <dl class="files-device-facts">
        <dt>Server URL</dt><dd>{url}</dd>
        <dt>Username</dt><dd><code>{credential.id}</code></dd>
        <dt>Application password</dt><dd><code>{credential.password}</code></dd>
      </dl>
      <footer><button type="button" class="fp-button files-button primary" data-variant="primary" onclick={() => credential = undefined}>Done</button></footer>
    {:else if revoking}
      <p>Revoke {revoking.name}? Its next connection will require a new password. Your files stay in Files.</p>
      <footer>
        <button type="button" class="fp-button files-button" onclick={() => revoking = undefined} disabled={busy}>Cancel</button>
        <button type="button" class="fp-button files-button primary" data-variant="primary" disabled={busy}
          onclick={() => void work(revoke, 'This device could not be revoked.')}>Revoke device</button>
      </footer>
    {:else}
      {#if devices.length}
        <ul class="files-devices-list">
          {#each devices as device (device.id)}
            <li><span><strong>{device.name}</strong><br><small>My files · added {new Date(device.createdAt).toLocaleDateString()}</small></span>
              <button type="button" class="fp-button files-button" onclick={() => revoking = device} disabled={busy}>Revoke</button>
            </li>
          {/each}
        </ul>
      {/if}
      <h3>Connect a device</h3>
      <p class="files-share-hint">A device can read and change everything in My files. Items others share with you stay in Files on the web.</p>
      <form onsubmit={event => { event.preventDefault(); void work(issue, 'Check your sign-in details and try again.') }}>
        <label class="files-field">Device or app name <input bind:value={name} maxlength="100" required/></label>
        <p class="files-share-hint">Confirm with your current sign-in details.</p>
        <label class="files-field">Sign-in name <input bind:value={login} autocomplete="username" required/></label>
        <label class="files-field">Password <input type="password" bind:value={password} autocomplete="current-password" required/></label>
        <label class="files-field">Verification code <input bind:value={code} inputmode="numeric" autocomplete="one-time-code" pattern={'[0-9]{6}'} required/></label>
        <footer>
          <button type="button" class="fp-button files-button" onclick={() => element?.close()}>Close</button>
          <button type="submit" class="fp-button files-button primary" data-variant="primary" disabled={busy}>Generate application password</button>
        </footer>
      </form>
    {/if}
  </dialog>
{/if}
