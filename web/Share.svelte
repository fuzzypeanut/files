<script lang="ts">
  import {onMount} from 'svelte'
  import RecipientPicker, {type ShareRecipient} from '../../design-system/src/RecipientPicker.svelte'
  import {Trash2, Users, User} from '@lucide/svelte'
  import {explain, type Api} from './api'
  import type {Node, Shares} from './types'

  let {api, node, onclose}: {api: Api; node: Node; onclose: (changed: boolean) => void} = $props()
  const id = $props.id()
  let element: HTMLDialogElement | undefined = $state()
  let shares: Shares = $state({people: [], groups: []})
  let target = $state<ShareRecipient>()
  let pickerKey = $state(0)
  let role: 'viewer' | 'editor' = $state('viewer')
  let working = $state(false)
  let error = $state('')
  let notice = $state('')
  let changed = false

  async function load() {
    try { shares = await api.get<Shares>('/shares', {id: node.id}) } catch (e) { error = explain(e) }
  }
  onMount(() => { element?.showModal(); void load() })

  async function grant(body: Record<string, string>, done: string) {
    working = true
    error = ''
    notice = ''
    try {
      shares = await api.send<Shares>('POST', `/shares?id=${node.id}`, body)
      changed = true
      notice = done
      return true
    } catch (e) { error = explain(e); return false } finally { working = false }
  }

  async function add(event: SubmitEvent) {
    event.preventDefault()
    if (!target) return
    const ok = await grant(target.kind === 'account' ? {granteeId: target.id, role} : {groupId: target.id, role},
      'Access granted.')
    if (ok) { target = undefined; pickerKey += 1 }
  }

  async function remove(query: string, label: string) {
    working = true
    error = ''
    try {
      await api.send('DELETE', `/shares?id=${node.id}&${query}`)
      changed = true
      notice = `Removed ${label}. Their access ended immediately.`
      await load()
    } catch (e) { error = explain(e) } finally { working = false }
  }
</script>

<dialog bind:this={element} class="fp-dialog files-share" aria-labelledby="{id}-title" onclose={() => onclose(changed)}>
  <h2 id="{id}-title">Share “{node.name}”</h2>
  <p class="files-share-hint">{node.kind === 'folder' ? 'People you add can open everything inside this folder.' : 'People you add can open this file.'} Editors can also add, rename and move items and upload new versions.</p>
  <form class="files-share-form" onsubmit={add}>
    {#key pickerKey}
      <RecipientPicker disabled={working} search={(query,cursor,signal) =>
        api.send('POST', `/shares/recipients?id=${node.id}`, {query,cursor}, {'Content-Type':'application/json'}, signal)}
        onselect={value => target = value} />
    {/key}
    <label>Permission
      <select class="fp-input" bind:value={role} aria-label="Permission">
        <option value="viewer">Viewer</option>
        <option value="editor">Editor</option>
      </select>
    </label>
    <button type="submit" class="fp-button files-button" data-variant="primary" disabled={working || !target}>Grant access</button>
  </form>
  {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
  {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}
  <h3>People and groups with access</h3>
  <ul class="files-share-list" aria-label="People and groups with access">
    <li><span class="files-glyph small"><User size={16}/></span><span class="files-share-who">You</span><span class="files-share-role">Owner</span></li>
    {#each shares.people as person (person.actorId)}
      {@const label=[person.displayName ?? 'Unavailable person',person.disambiguator].filter(Boolean).join(' · ')}
      <li>
        <span class="files-glyph small"><User size={16}/></span>
        <span class="files-share-who" >{label}</span>
        <select aria-label={`Access for ${label}`} value={person.role} disabled={working}
          onchange={event => grant({granteeId: person.actorId, role: event.currentTarget.value}, 'Access updated.')}>
          <option value="viewer">Viewer</option><option value="editor">Editor</option>
        </select>
        <button type="button" class="files-icon" aria-label={`Remove ${label}`} title="Remove access" disabled={working}
          onclick={() => remove(`actor=${person.actorId}`, label)}><Trash2 size={16}/></button>
      </li>
    {/each}
    {#each shares.groups as group (group.groupId)}
      {@const label=group.displayName ?? 'Unavailable group'}
      <li>
        <span class="files-glyph small"><Users size={16}/></span>
        <span class="files-share-who">{label}</span>
        <select aria-label={`Access for group ${label}`} value={group.role} disabled={working}
          onchange={event => grant({groupId: group.groupId, role: event.currentTarget.value}, 'Access updated.')}>
          <option value="viewer">Viewer</option><option value="editor">Editor</option>
        </select>
        <button type="button" class="files-icon" aria-label={`Remove group ${label}`} title="Remove access" disabled={working}
          onclick={() => remove(`group=${encodeURIComponent(group.groupId)}`, label)}><Trash2 size={16}/></button>
      </li>
    {/each}
  </ul>
  <footer><button type="button" class="fp-button files-button primary" data-variant="primary" onclick={() => element?.close()}>Done</button></footer>
</dialog>
