<script lang="ts">
  import {onMount} from 'svelte'
  import {explain, size, type Api} from './api'
  import type {ExternalFolder, ExternalPage} from './types'

  // External folders on operator-approved destinations (PRD 0048 increment 2), inside Storage administration. The
  // operator approves destinations; an administrator only picks one by name. The service enforces every rule.
  let {api}: {api: Api} = $props()
  const id = $props.id()
  const GiB = 1024 ** 3
  const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
  let page: ExternalPage | undefined = $state()
  let name = $state('')
  let destination = $state('')
  let limit = $state(100)
  let limits: Record<string, number> = $state({})
  let grantee: Record<string, string> = $state({})
  let kinds: Record<string, 'account' | 'group'> = $state({})
  let roles: Record<string, 'viewer' | 'editor'> = $state({})
  let confirming = $state('')
  let working = $state(false)
  let error = $state('')
  let notice = $state('')

  const label = (destinationId: string) => page?.destinations.find(d => d.id === destinationId)?.name ?? destinationId

  function remember(folder: ExternalFolder) {
    if (!page) return
    const index = page.folders.findIndex(f => f.id === folder.id)
    if (index >= 0) page.folders[index] = folder; else page.folders.push(folder)
    limits[folder.id] = Math.round(folder.quota / GiB * 100) / 100
    kinds[folder.id] ??= 'account'
    roles[folder.id] ??= 'editor'
  }

  onMount(() => {
    void (async () => {
      try {
        const loaded = await api.get<ExternalPage>('/admin/external')
        page = {destinations: loaded.destinations, folders: []}
        for (const folder of loaded.folders) remember(folder)
        destination = loaded.destinations[0]?.id ?? ''
      } catch (e) { error = explain(e) }
    })()
  })

  async function run(action: () => Promise<void>, done: string) {
    working = true
    error = ''
    notice = ''
    try { await action(); notice = done } catch (e) { error = explain(e, 'Check the details and try again.') } finally { working = false }
  }

  function create(event: SubmitEvent) {
    event.preventDefault()
    if (!(limit > 0)) { error = 'Enter a limit greater than zero.'; return }
    void run(async () => {
      remember(await api.send<ExternalFolder>('POST', '/admin/external', {name: name.trim(), destination, quotaBytes: Math.round(limit * GiB)}))
      name = ''
    }, 'External folder created. Give members access to it below.')
  }

  function resize(event: SubmitEvent, folder: ExternalFolder) {
    event.preventDefault()
    if (!(limits[folder.id] > 0)) { error = 'Enter a limit greater than zero.'; return }
    void run(async () => {
      remember(await api.send<ExternalFolder>('PUT', `/admin/external?id=${folder.id}`, {quotaBytes: Math.round(limits[folder.id] * GiB)}))
    }, 'Storage limit saved.')
  }

  function grant(event: SubmitEvent, folder: ExternalFolder) {
    event.preventDefault()
    const value = (grantee[folder.id] ?? '').trim()
    const account = kinds[folder.id] === 'account'
    if (account && !UUID.test(value.toLowerCase())) { error = 'Enter an account ID.'; return }
    if (!account && !value) { error = 'Enter a group ID.'; return }
    const body = account ? {granteeId: value.toLowerCase(), role: roles[folder.id]} : {groupId: value, role: roles[folder.id]}
    void run(async () => {
      remember(await api.send<ExternalFolder>('PUT', `/admin/external/access?id=${folder.id}`, body))
      grantee[folder.id] = ''
    }, 'Access granted.')
  }

  function revoke(folder: ExternalFolder, subject: {actor?: string; group?: string}) {
    const query = new URLSearchParams({id: folder.id, ...subject})
    void run(async () => { remember(await api.send<ExternalFolder>('DELETE', `/admin/external/access?${query}`)) }, 'Their access ended immediately.')
  }

  function remove(folder: ExternalFolder) {
    if (confirming !== folder.id) { confirming = folder.id; return }
    void run(async () => {
      await api.send('DELETE', `/admin/external?id=${folder.id}`)
      if (page) page.folders = page.folders.filter(f => f.id !== folder.id)
      confirming = ''
    }, `“${folder.name}” was removed. Its files are being deleted from the external storage.`)
  }
</script>

<section class="files-external" aria-labelledby="{id}-title">
  <h3 id="{id}-title">External storage</h3>
  {#if !page}
    {#if error}<p class="files-dialog-error" role="alert">{error}</p>{:else}<p class="files-share-hint">Loading…</p>{/if}
  {:else if !page.destinations.length && !page.folders.length}
    <p class="files-share-hint">No external storage is approved. The operator of this installation approves S3-compatible destinations such as Backblaze B2, Wasabi or MinIO; they then appear here.</p>
  {:else}
    <p class="files-share-hint">A folder on external storage that the operator approved. Members you give access to find it in Shared with me. Its files count only toward the folder's own limit, and it has no trash: deleting a file there removes it permanently.</p>
    {#if page.destinations.length}
      <form class="files-external-create" onsubmit={create} aria-label="New external folder">
        <label class="files-field">Folder name<input class="fp-input" required maxlength="255" bind:value={name} disabled={working}/></label>
        <label class="files-field">Destination
          <select class="fp-input" bind:value={destination} disabled={working}>
            {#each page.destinations as option (option.id)}<option value={option.id}>{option.name}</option>{/each}
          </select>
        </label>
        <label class="files-field">Limit (GiB)<input class="fp-input" type="number" min="0.01" step="0.01" required bind:value={limit} disabled={working}/></label>
        <button type="submit" class="fp-button files-button" disabled={working || !name.trim()}>Create folder</button>
      </form>
    {/if}
    {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
    {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}
    <ul class="files-external-list" aria-label="External folders">
      {#each page.folders as folder (folder.id)}
        <li aria-label={folder.name}>
          <header>
            <strong>{folder.name}</strong>
            <span>{label(folder.destination)}{#if !folder.available} · <em>no longer approved by the operator</em>{/if}</span>
            <span>{size(folder.used)} of {size(folder.quota)} used</span>
          </header>
          <form class="files-external-row" onsubmit={event => resize(event, folder)}>
            <label class="files-field">Limit (GiB)<input class="fp-input" type="number" min="0.01" step="0.01" required bind:value={limits[folder.id]}
              aria-label={`Limit in GiB for ${folder.name}`} disabled={working}/></label>
            <button type="submit" class="fp-button files-button" disabled={working} aria-label={`Save limit for ${folder.name}`}>Save</button>
          </form>
          <ul class="files-external-access" aria-label={`Access to ${folder.name}`}>
            {#each folder.people as person (person.actorId)}
              <li><code>{person.actorId}</code> {person.role === 'editor' ? 'Editor' : 'Viewer'}
                <button type="button" class="fp-button files-button" disabled={working} aria-label={`Remove ${person.actorId} from ${folder.name}`}
                  onclick={() => revoke(folder, {actor: person.actorId})}>Remove</button></li>
            {/each}
            {#each folder.groups as group (group.groupId)}
              <li>Group <code>{group.groupId}</code> {group.role === 'editor' ? 'Editor' : 'Viewer'}
                <button type="button" class="fp-button files-button" disabled={working} aria-label={`Remove group ${group.groupId} from ${folder.name}`}
                  onclick={() => revoke(folder, {group: group.groupId})}>Remove</button></li>
            {:else}
              {#if !folder.people.length}<li>Nobody has access yet.</li>{/if}
            {/each}
          </ul>
          <form class="files-external-row" onsubmit={event => grant(event, folder)} aria-label={`Give access to ${folder.name}`}>
            <select class="fp-input" bind:value={kinds[folder.id]} aria-label="Account or group" disabled={working}>
              <option value="account">Account ID</option><option value="group">Group ID</option>
            </select>
            <input class="fp-input" bind:value={grantee[folder.id]} aria-label={`ID to give access to ${folder.name}`} autocomplete="off" spellcheck="false" disabled={working}/>
            <select class="fp-input" bind:value={roles[folder.id]} aria-label="Role" disabled={working}>
              <option value="editor">Editor</option><option value="viewer">Viewer</option>
            </select>
            <button type="submit" class="fp-button files-button" disabled={working}>Give access</button>
          </form>
          <button type="button" class="fp-button files-button danger" data-variant="destructive" disabled={working} onclick={() => remove(folder)}>
            {confirming === folder.id ? `Confirm: delete “${folder.name}” and its files` : 'Delete folder'}
          </button>
        </li>
      {:else}
        <li>No external folders yet.</li>
      {/each}
    </ul>
  {/if}
</section>
