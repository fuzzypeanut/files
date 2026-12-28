<script lang="ts">
  import {onMount} from 'svelte'
  import {explain, size, type Api} from './api'
  import type {MemberQuota, QuotaPage} from './types'
  import External from './External.svelte'

  // Storage administration on Files' separately permissioned administration route (PRD 0047). The service refuses
  // every request that is not delegated for org.fuzzypeanut.files.administer; this dialog only presents the result.
  let {api, onclose}: {api: Api; onclose: () => void} = $props()
  const id = $props.id()
  const GiB = 1024 ** 3
  let element: HTMLDialogElement | undefined = $state()
  let members: MemberQuota[] = $state([])
  let defaultQuota = $state(0)
  let next: string | null = $state(null)
  let drafts: Record<string, number> = $state({})
  let lookup = $state('')
  let working = $state(false)
  let loaded = $state(false)
  let error = $state('')
  let notice = $state('')

  const gib = (bytes: number) => bytes / GiB
  const stored = (row: MemberQuota) => gib(row.override ?? row.quota)
  const capped = (row: MemberQuota) => row.override !== null && row.override > row.quota

  function remember(rows: MemberQuota[], replace = false) {
    const known = replace ? [] : [...members]
    for (const row of rows) {
      const index = known.findIndex(item => item.member === row.member)
      if (index >= 0) known[index] = row; else known.push(row)
      drafts[row.member] = stored(row)
    }
    members = known
  }

  async function page(after?: string) {
    const result = await api.get<QuotaPage>('/admin/quotas', {after})
    defaultQuota = result.defaultQuota
    next = result.nextCursor
    remember(result.items, !after)
  }

  onMount(() => {
    element?.showModal()
    void (async () => {
      try { await page(); loaded = true } catch (e) { error = explain(e) }
    })()
  })

  async function more() {
    if (!next) return
    working = true
    try { await page(next) } catch (e) { error = explain(e) } finally { working = false }
  }

  async function find(event: SubmitEvent) {
    event.preventDefault()
    const member = lookup.trim().toLowerCase()
    error = ''
    notice = ''
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(member)) { error = 'Enter an account ID.'; return }
    working = true
    try {
      remember((await api.get<QuotaPage>('/admin/quotas', {member})).items)
      lookup = ''
    } catch (e) { error = explain(e) } finally { working = false }
  }

  async function change(member: string, bytes: number | null) {
    working = true
    error = ''
    notice = ''
    try {
      remember([await api.send<MemberQuota>('PUT', '/admin/quota', {member, bytes})])
      notice = bytes === null ? 'The limit is back to the default.' : 'Storage limit saved.'
    } catch (e) { error = explain(e, 'Check the limit and try again.') } finally { working = false }
  }

  function save(event: SubmitEvent, row: MemberQuota) {
    event.preventDefault()
    const member = row.member
    const value = drafts[member]
    if (row.override !== null && value === stored(row)) return
    if (!(value > 0)) { error = 'Enter a limit greater than zero.'; return }
    void change(member, Math.round(value * GiB))
  }
</script>

<dialog bind:this={element} class="files-settings files-admin" aria-labelledby="{id}-title" onclose={onclose}>
  <h2 id="{id}-title">Storage administration</h2>
  <p class="files-share-hint">Each member's storage limit in this organization. Members without their own limit use the default{#if loaded} of {size(defaultQuota)}{/if}. A lower limit never deletes files; it stops new uploads until usage is below it.</p>
  <form class="files-admin-lookup" onsubmit={find}>
    <label class="files-field">Account ID<input class="fp-input" bind:value={lookup} autocomplete="off" spellcheck="false" disabled={working}/></label>
    <button type="submit" class="fp-button files-button" disabled={working || !loaded}>Find member</button>
  </form>
  {#if error}<p class="files-dialog-error" role="alert">{error}</p>{/if}
  {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}
  <table class="files-admin-table" aria-label="Member storage" aria-busy={!loaded}>
    <thead><tr><th scope="col">Account ID</th><th scope="col">Used</th><th scope="col">Limit (GiB)</th><th scope="col"><span class="visually-hidden">Actions</span></th></tr></thead>
    <tbody>
      {#each members as row (row.member)}
        <tr>
          <th scope="row"><code>{row.member}</code></th>
          <td>{size(row.used)}{#if row.reserved} · {size(row.reserved)} uploading{/if}</td>
          <td>
            <form id="{id}-{row.member}" onsubmit={event => save(event, row)}>
              <input class="fp-input" type="number" min={1 / GiB} step="any" required
                max={capped(row) ? gib(row.quota) : undefined}
                aria-describedby="{id}-source-{row.member}" bind:value={drafts[row.member]}
                aria-label={`Limit in GiB for ${row.member}`} disabled={working}/>
            </form>
            <small id="{id}-source-{row.member}">
              {#if capped(row)}
                Server limit of {gib(row.quota)} GiB applies. Your saved limit is unchanged.
              {:else}
                {row.override === null ? 'Default' : 'Custom'}
              {/if}
            </small>
          </td>
          <td class="files-admin-actions">
            <button type="submit" form="{id}-{row.member}" class="fp-button files-button"
              disabled={working || (row.override !== null && drafts[row.member] === stored(row))}
              aria-label={`Save limit for ${row.member}`}>Save</button>
            {#if row.override !== null}
              <button type="button" class="fp-button files-button" disabled={working} aria-label={`Use the default for ${row.member}`}
                onclick={() => change(row.member, null)}>Use default</button>
            {/if}
          </td>
        </tr>
      {:else}
        {#if loaded}<tr><td colspan="4">No member has stored files yet.</td></tr>{/if}
      {/each}
    </tbody>
  </table>
  <External {api}/>
  <footer>
    {#if next}<button type="button" class="fp-button files-button" disabled={working} onclick={more}>Show more</button>{/if}
    <button type="button" class="fp-button files-button primary" data-variant="primary" onclick={() => element?.close()}>Close</button>
  </footer>
</dialog>
