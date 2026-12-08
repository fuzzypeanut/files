<script lang="ts">
  import {onMount} from 'svelte'
  import {ChevronRight, Folder as FolderIcon} from '@lucide/svelte'
  import {explain, type Api} from './api'
  import type {Folder, Node, Page} from './types'

  let {api, mode, nodes, working, error, onchoose, oncancel}: {
    api: Api; mode: 'move' | 'copy'; nodes: Node[]; working: boolean; error: string
    onchoose: (destination: string) => void; oncancel: () => void
  } = $props()
  const id = $props.id()
  let element: HTMLDialogElement | undefined = $state()
  let at: string | null = $state(null)
  let folder: Folder = $state({id: null, name: 'My files', path: []})
  let folders: Node[] = $state([])
  let next: string | null = $state(null)
  let loading = $state(true)
  let problem = $state('')
  const moving = $derived(new Set(nodes.map(node => node.id)))
  // A folder cannot go into itself or its own contents; the picker never descends into a moving folder.
  const blocked = $derived(at !== null && (moving.has(at) || folder.path.some(crumb => moving.has(crumb.id))))
  const unchanged = $derived(mode === 'move' && nodes.every(node => (node.parent ?? null) === at))

  async function load(target: string | null, more = false) {
    loading = true
    problem = ''
    try {
      const page = await api.get<Page>('/nodes', {parent: target ?? 'root', sort: 'name', limit: 200, after: more ? next ?? undefined : undefined})
      at = target
      if (page.folder) folder = page.folder
      const found = page.items.filter(item => item.kind === 'folder')
      folders = more ? [...folders, ...found] : found
      next = page.nextCursor
    } catch (e) { problem = explain(e) } finally { loading = false }
  }

  onMount(() => { element?.showModal(); void load(null) })
</script>

<dialog bind:this={element} class="files-picker" aria-labelledby="{id}-title" onclose={oncancel}>
  <h2 id="{id}-title">{mode === 'move' ? 'Move' : 'Copy'} {nodes.length === 1 ? `“${nodes[0].name}”` : `${nodes.length} items`}</h2>
  <nav class="files-crumbs" aria-label="Destination path">
    <ol>
      <li><button type="button" onclick={() => load(null)}>My files</button></li>
      {#each folder.path as crumb (crumb.id)}
        <li><ChevronRight size={15} aria-hidden="true"/><button type="button" onclick={() => load(crumb.id)}>{crumb.name}</button></li>
      {/each}
    </ol>
  </nav>
  <ul class="files-picker-list" aria-label="Folders" aria-busy={loading}>
    {#each folders as item (item.id)}
      <li><button type="button" disabled={moving.has(item.id)} onclick={() => load(item.id)}><FolderIcon size={17}/> {item.name}</button></li>
    {:else}
      {#if !loading}<li class="files-picker-empty">No folders here</li>{/if}
    {/each}
    {#if next}<li><button type="button" class="files-picker-more" onclick={() => load(at, true)}>Show more folders</button></li>{/if}
  </ul>
  {#if problem || error}<p class="files-dialog-error" role="alert">{problem || error}</p>{/if}
  {#if blocked}<p class="files-dialog-error" role="status">A folder cannot be {mode === 'move' ? 'moved' : 'copied'} into itself.</p>{/if}
  <footer>
    <button type="button" class="fp-button files-button" onclick={() => element?.close()}>Cancel</button>
    <button type="button" class="fp-button files-button primary" data-variant="primary" disabled={working || loading || blocked || unchanged} onclick={() => onchoose(at ?? 'root')}>
      {mode === 'move' ? 'Move here' : 'Copy here'}
    </button>
  </footer>
</dialog>
