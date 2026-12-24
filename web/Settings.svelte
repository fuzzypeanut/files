<script lang="ts">
  import {onMount} from 'svelte'
  import {explain, failure, size, type Api} from './api'
  import type {Usage} from './types'

  let {api, usage, onclose}: {api: Api; usage: Usage | undefined; onclose: () => void} = $props()
  const id = $props.id()
  let element: HTMLDialogElement | undefined = $state()
  let trashDays = $state(30)
  let keepRevisions = $state(25)
  let limitAge = $state(false)
  let revisionDays = $state(365)
  let working = $state(false)
  const path = '/settings/personal'
  const trash = 'org.fuzzypeanut.files.trash-days'
  const count = 'org.fuzzypeanut.files.keep-revisions'
  const age = 'org.fuzzypeanut.files.revision-days'
  type Snapshot = {revision: number; values: Record<string, number | undefined>}
  type Write = {revision: number; requestId: string; values: Record<string, number | null>}
  let saved = $state<Snapshot>()
  let pending = $state<Write>()
  let stale = $state(false)
  let error = $state('')
  let notice = $state('')

  onMount(() => {
    element?.showModal()
    void reload()
  })

  async function reload() {
    working = true
    error = notice = ''
    try {
      const current = await api.get<Snapshot>(path)
      trashDays = current.values[trash] ?? 30
      keepRevisions = current.values[count] ?? 25
      limitAge = current.values[age] !== undefined
      revisionDays = current.values[age] ?? 365
      saved = current
      stale = false
      pending = undefined
    } catch (e) { error = explain(e) } finally { working = false }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault()
    if (!saved || working || stale) return
    error = notice = ''
    if (!pending) {
      // A displayed default is not an explicit choice. Leave untouched settings alone.
      const values: Write['values'] = {}
      if (trashDays !== (saved.values[trash] ?? 30)) values[trash] = trashDays
      if (keepRevisions !== (saved.values[count] ?? 25)) values[count] = keepRevisions
      const days = limitAge ? revisionDays : null
      if (days !== (saved.values[age] ?? null)) values[age] = days
      if (!Object.keys(values).length) {
        notice = 'No changes to save.'
        return
      }
      pending = {revision: saved.revision, requestId: crypto.randomUUID(), values}
    }
    working = true
    try {
      saved = await api.send<Snapshot>('PUT', path, pending)
      pending = undefined
      notice = 'Settings saved.'
    } catch (e) {
      const {status} = failure(e)
      if (status === 409) {
        pending = undefined
        stale = true
        error = 'Retention settings changed elsewhere. Reload the saved settings before editing again.'
      } else if (status && status >= 400 && status < 500) {
        pending = undefined
        error = explain(e, 'Check the values and try again.')
      } else {
        error = 'The save could not be confirmed. Retry to check the same change, or reload the saved settings.'
      }
    } finally { working = false }
  }
</script>

<dialog bind:this={element} class="files-settings" aria-labelledby="{id}-title" onclose={onclose}>
  <form onsubmit={submit}>
    <fieldset disabled={working || !saved || stale || !!pending} aria-busy={working}>
    <h2 id="{id}-title">Files settings</h2>
    {#if usage}<p>Storage: {size(usage.used)} of {size(usage.quota)} used. Your administrator sets your storage limit.</p>{/if}
    <label class="files-field">Delete items in the trash after (days)
      <input type="number" min="1" max="365" required bind:value={trashDays}/>
    </label>
    <label class="files-field">Versions to keep for each file
      <input type="number" min="1" max="100" required bind:value={keepRevisions}/>
    </label>
    <label class="files-check"><input type="checkbox" bind:checked={limitAge}/> Also delete older versions after a number of days</label>
    {#if limitAge}
      <label class="files-field">Delete older versions after (days)
        <input type="number" min="1" max="3650" required bind:value={revisionDays}/>
      </label>
    {/if}
    <p class="files-share-hint">The current version of a file is always kept.</p>
    </fieldset>
    {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
    {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}
    <footer>
      <button type="button" class="fp-button files-button" onclick={() => element?.close()}>Close</button>
      {#if stale || pending || (!saved && error)}
        <button type="button" class="fp-button files-button" disabled={working} onclick={reload}>Reload settings</button>
      {/if}
      <button type="submit" class="fp-button files-button primary" data-variant="primary" disabled={working || !saved || stale}>{pending && !working ? 'Retry save' : 'Save settings'}</button>
    </footer>
  </form>
</dialog>
