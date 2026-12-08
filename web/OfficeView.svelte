<script lang="ts">
  // Unified Office discovery: each bound provider's own authorized list, shown as a separate group. Nothing is stored.
  import {untrack} from 'svelte'
  import {FileDown, Link2} from '@lucide/svelte'
  import {when} from './api'
  import {Office, type Formats, type Provider, type Resource} from './office'
  import type {Context} from './types'

  let {context, providers, formats, query = '', onopen, onlink, onexport}: {
    context: Context; providers: Provider[]; formats: Record<string, Formats>; query?: string
    onopen: (resource: Resource) => void; onlink: (provider: Provider, resource: Resource) => void
    onexport: (provider: Provider, resource: Resource, extension: string) => void
  } = $props()

  type Group = {provider: Provider; items: Resource[]; next: string | null; state: 'loading' | 'ready' | 'unavailable'}
  let groups: Group[] = $state([])

  async function fill(group: Group, more = false) {
    try {
      const page = await new Office(context, group.provider).list(query, more ? group.next ?? undefined : undefined)
      group.items = more ? [...group.items, ...page.items] : page.items
      group.next = page.nextCursor
      group.state = 'ready'
    } catch {
      group.state = 'unavailable'
    }
    groups = [...groups]
  }

  $effect(() => {
    // Reload when the providers or the query change; the loads themselves must not re-trigger this effect.
    const fresh: Group[] = providers.map(provider => ({provider, items: [], next: null, state: 'loading'}))
    void query
    untrack(() => {
      groups = fresh
      for (const group of groups) void fill(group)
    })
  })

  const role = (r: Resource) => r.access === 'owner' ? '' : r.access === 'editor' ? 'Editor' : r.access === 'commenter' ? 'Commenter' : 'Viewer'
</script>

{#each groups as group (group.provider.plugin)}
  <section class="files-office" aria-label={group.provider.label}>
    <h2>{group.provider.label}</h2>
    {#if group.state === 'loading'}
      <p class="files-status" role="status">Loading…</p>
    {:else if group.state === 'unavailable'}
      <p class="files-status" role="status">{group.provider.label} is unavailable right now.</p>
    {:else if !group.items.length}
      <p class="files-status">{query ? `No matching ${group.provider.label.toLowerCase()}.` : `No ${group.provider.label.toLowerCase()} yet.`}</p>
    {:else}
      <ul class="files-items" aria-label={`${group.provider.label} resources`}>
        {#each group.items as resource (resource.reference.id)}
          <li class="files-row files-office-row">
            <button type="button" class="files-open" onclick={() => onopen(resource)} title={`Open ${resource.title} in ${group.provider.label}`}>
              <span class="files-name">{resource.title}</span>
              {#if role(resource)}<span class="files-role-badge small">{role(resource)}</span>{/if}
            </button>
            <span class="files-col-meta">{when(resource.updatedAt, true)}</span>
            <div class="files-office-actions">
              <button type="button" class="files-icon" aria-label={`Add ${resource.title} to My files`} title="Add to My files"
                onclick={() => onlink(group.provider, resource)}><Link2 size={16}/></button>
              {#each formats[group.provider.plugin]?.export ?? [] as format (format.extension)}
                <button type="button" class="files-icon" aria-label={`Save a copy of ${resource.title} as ${format.extension}`} title={`Save a copy as ${format.extension}`}
                  onclick={() => onexport(group.provider, resource, format.extension)}><FileDown size={16}/></button>
              {/each}
            </div>
          </li>
        {/each}
      </ul>
      {#if group.next}<div class="files-more"><button type="button" class="fp-button files-button" onclick={() => fill(group, true)}>Load more</button></div>{/if}
    {/if}
  </section>
{/each}
