<script lang="ts">
  import {onMount} from 'svelte'
  import {explain, size, type Api} from './api'
  import type {Retention, Usage} from './types'

  let {api, usage, onclose}: {api: Api; usage: Usage | undefined; onclose: () => void} = $props()
  const id = $props.id()
  let element: HTMLDialogElement | undefined = $state()
  let trashDays = $state(30)
  let keepRevisions = $state(25)
  let limitAge = $state(false)
  let revisionDays = $state(365)
  let working = $state(false)
  // The form stays disabled until the current settings arrive, so an early edit cannot be overwritten.
  let loaded = $state(false)
  let error = $state('')
  let notice = $state('')

  onMount(() => {
    element?.showModal()
    void (async () => {
      try {
        const current = await api.get<Retention>('/settings')
        trashDays = current.trashDays
        keepRevisions = current.keepRevisions
        limitAge = current.revisionDays !== null
        revisionDays = current.revisionDays ?? 365
        loaded = true
      } catch (e) { error = explain(e) }
    })()
  })

  async function submit(event: SubmitEvent) {
    event.preventDefault()
    working = true
    error = ''
    try {
      await api.send('PUT', '/settings', {trashDays, keepRevisions, revisionDays: limitAge ? revisionDays : null})
      notice = 'Settings saved.'
    } catch (e) { error = explain(e, 'Check the values and try again.') } finally { working = false }
  }
</script>

<dialog bind:this={element} class="files-settings" aria-labelledby="{id}-title" onclose={onclose}>
  <form onsubmit={submit}>
    <fieldset disabled={!loaded} aria-busy={!loaded}>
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
      <button type="submit" class="fp-button files-button primary" data-variant="primary" disabled={working || !loaded}>Save settings</button>
    </footer>
  </form>
</dialog>
