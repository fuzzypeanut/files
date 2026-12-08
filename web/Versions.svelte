<script lang="ts">
  import {onMount} from 'svelte'
  import {Download, RotateCcw} from '@lucide/svelte'
  import {explain, size, when, type Api} from './api'
  import type {Node, Revision} from './types'

  let {api, node, ondownload, onclose}: {
    api: Api; node: Node; ondownload: (revision: number) => void; onclose: (changed: boolean) => void
  } = $props()
  const id = $props.id()
  let element: HTMLDialogElement | undefined = $state()
  // The dialog starts from the item it opened for and then follows the server's answers.
  // svelte-ignore state_referenced_locally
  let current: Node = $state(node)
  let items: Revision[] = $state([])
  let loading = $state(true)
  let working = $state(false)
  let error = $state('')
  let notice = $state('')
  let changed = false

  async function load() {
    loading = true
    try {
      const result = await api.get<{node: Node; items: Revision[]}>('/revisions', {id: node.id})
      current = result.node
      items = result.items
    } catch (e) { error = explain(e) } finally { loading = false }
  }
  onMount(() => { element?.showModal(); void load() })

  async function restore(number: number) {
    working = true
    error = ''
    try {
      current = await api.send<Node>('POST', `/revision/restore?id=${node.id}&number=${number}`, undefined, {'If-Match': `"${current.revision}"`})
      changed = true
      notice = `Version ${number} is now the current version.`
      await load()
    } catch (e) { error = explain(e) } finally { working = false }
  }
</script>

<dialog bind:this={element} class="files-versions" aria-labelledby="{id}-title" onclose={() => onclose(changed)}>
  <h2 id="{id}-title">Version history of “{current.name}”</h2>
  {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
  {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}
  {#if loading}
    <p role="status">Loading versions…</p>
  {:else}
    <ul class="files-version-list" aria-label="Versions">
      {#each items as item (item.number)}
        <li>
          <div>
            <strong>Version {item.number}{item.current ? ' · Current' : ''}</strong>
            <span>{when(item.createdAt)} · {size(item.size)}{#if !item.byMe} · by someone else{/if}</span>
          </div>
          <button type="button" class="files-icon" aria-label={`Download version ${item.number}`} title="Download this version" onclick={() => ondownload(item.number)}><Download size={16}/></button>
          {#if !item.current && current.access !== 'viewer'}
            <button type="button" class="fp-button files-button small" disabled={working} onclick={() => restore(item.number)}><RotateCcw size={14}/> Restore</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  <footer><button type="button" class="fp-button files-button primary" data-variant="primary" onclick={() => element?.close()}>Close</button></footer>
</dialog>
