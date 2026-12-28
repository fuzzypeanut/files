<script lang="ts">
  import {onMount, tick} from 'svelte'
  import './files.css'
  import {ArrowDown, ArrowUp, ChevronRight, Clock, Cloud, Copy, Download, Ellipsis, Eye, File as FileIcon, FileArchive, FileAudio, FileImage, FileText, FileVideo, FileUp,
    Folder as FolderIcon, FolderInput, FolderPlus, HardDrive, History, Info, LayoutGrid, List, Pencil, Plus, RotateCcw, Search, Settings as Gear,
    Link2, Briefcase, Share2, Star, Trash2, Upload, Users, X} from '@lucide/svelte'
  import {Api, explain, failure, fileSource, save, size, typeLabel, upload, when} from './api'
  import FolderPicker from './FolderPicker.svelte'
  import Preview from './Preview.svelte'
  import SettingsDialog from './Settings.svelte'
  import AdminDialog from './Admin.svelte'
  import Devices from './Devices.svelte'
  import Share from './Share.svelte'
  import Thumb from './Thumb.svelte'
  import Versions from './Versions.svelte'
  import OfficeView from './OfficeView.svelte'
  import {Office, PROVIDERS, importable, workspaceAddress, type Formats, type Provider, type Resource} from './office'
  import type {Context, Folder, Node, Page, RetentionSummary, Sort, Task, Usage, View} from './types'

  let {context}: {context: Context} = $props()
  // The mount context is fixed for the life of this mount.
  // svelte-ignore state_referenced_locally
  const api = new Api(context)
  const id = $props.id()

  type Dialog = {kind: 'folder' | 'rename' | 'delete' | 'empty' | 'properties' | 'move' | 'copy' | 'preview' | 'share' | 'versions' | 'settings' | 'admin' | 'office'
    nodes: Node[]; provider?: Provider}
  const views: {id: View; label: string; icon: typeof FolderIcon; empty: string}[] = [
    {id: 'files', label: 'My files', icon: HardDrive, empty: 'Upload files or create a folder to get started. You can also drop files here.'},
    {id: 'shared', label: 'Shared with me', icon: Users, empty: 'Files and folders others share with you appear here.'},
    {id: 'office', label: 'Office', icon: Briefcase, empty: ''},
    {id: 'recent', label: 'Recent', icon: Clock, empty: 'Files you open, upload or change appear here for 30 days.'},
    {id: 'favorites', label: 'Favorites', icon: Star, empty: 'Add files and folders to favorites to find them quickly.'},
    {id: 'trash', label: 'Trash', icon: Trash2, empty: 'Items in the trash are deleted forever after 30 days.'},
  ]

  let view = $state<View>('files')
  let folderId: string | null = $state(null)
  let folder: Folder = $state({id: null, name: 'My files', path: []})
  let items: Node[] = $state([])
  let nextCursor: string | null = $state(null)
  let sort = $state<Sort>('name')
  let order: 'asc' | 'desc' = $state('asc')
  let layout: 'list' | 'grid' = $state('list')
  let query = $state('')
  let searched = $state('')
  let selected: string[] = $state([])
  let anchor: string | undefined
  let loading = $state(true)
  let working = $state(false)
  let error = $state('')
  let notice = $state('')
  let usage: Usage | undefined = $state()
  let noticeUntil = $state<string | null>(null)
  let acknowledging = $state(false)
  let noticeRequest = 0

  async function refreshRetention() {
    const request = ++noticeRequest
    try {
      const summary = await api.get<RetentionSummary>('/retention')
      if (request === noticeRequest) noticeUntil = summary.noticeUntil
    } catch { /* Preserve an existing warning until the next refresh. */ }
  }

  async function acknowledgeNotice() {
    if (!noticeUntil || acknowledging) return
    acknowledging = true
    try {
      await api.send('PUT', '/retention/notice', {until: noticeUntil})
      await refreshRetention()
    } catch (e) { error = explain(e, 'Could not dismiss the retention notice.') }
    finally { acknowledging = false }
  }
  /** Whether the service accepts this member on the administration route. Shown only then; enforced by the service. */
  let administrator = $state(false)
  let tasks: Task[] = $state([])
  let menu: string | undefined = $state()
  let newMenu = $state(false)
  let dialog: Dialog | undefined = $state()
  let dialogElement: HTMLDialogElement | undefined = $state()
  let nameValue = $state('')
  let dialogError = $state('')
  let dragDepth = $state(0)
  let dropTarget: string | undefined = $state()
  let picker: HTMLInputElement | undefined = $state()
  let versionPicker: HTMLInputElement | undefined = $state()
  let versionTarget: Node | undefined
  let loader: AbortController | undefined
  let searchTimer: ReturnType<typeof setTimeout> | undefined
  // Authorized editor contributions and link targets resolved for display (never stored).
  let bound: Provider[] = $state([])
  let formats: Record<string, Formats> = $state({})
  let resolved: Record<string, Resource | null> = $state({})
  const providerOf = (plugin?: string) => bound.find(p => p.plugin === plugin)
  const shownViews = $derived(views.filter(v => v.id !== 'office' || bound.length))

  const active = $derived(tasks.some(task => task.status === 'queued' || task.status === 'uploading'))
  const selection = $derived(items.filter(item => selected.includes(item.id)))
  const current = $derived(views.find(item => item.id === view))
  const heading = $derived(view === 'search' ? `Results for “${searched}”` : view === 'files' ? folder.name : current?.label ?? '')
  const uploadTarget = $derived(view === 'files' ? {id: folderId ?? 'root', name: folder.name} : {id: 'root', name: 'My files'})
  /** Whether the open folder accepts new items: the member's own files, or a folder shared with them as editor. */
  const canEdit = $derived(view !== 'files' || (folder.access ?? 'owner') !== 'viewer')
  /** An external folder itself (PRD 0048) is named and placed by an administrator, so members cannot change it. */
  const editable = (node: Node) => node.access !== 'viewer' && !(node.external && node.parent === null)

  $effect(() => { if (dialogElement && dialog && !dialogElement.open) dialogElement.showModal() })

  function parseLocation(location = '/') {
    const [path, search] = location.split('?')
    const params = new URLSearchParams(search ?? '')
    const match = /^\/folder\/([0-9a-f-]{36})$/i.exec(path)
    if (match) return {view: 'files' as View, folder: match[1]}
    if (path === '/recent' || path === '/favorites' || path === '/trash' || path === '/shared' || path === '/office') return {view: path.slice(1) as View, folder: null}
    if (path === '/search' && params.get('q')) return {view: 'search' as View, folder: null, q: params.get('q')!}
    return {view: 'files' as View, folder: null}
  }

  function address(next: View, target: string | null, q = '') {
    if (next === 'files') return target ? `/folder/${target}` : '/'
    if (next === 'search') return `/search?q=${encodeURIComponent(q)}`
    return `/${next}`
  }

  /** Shell addresses give history and deep links; while uploads run, navigate in place so they continue. */
  function go(next: View, target: string | null = null, q = '') {
    menu = undefined
    newMenu = false
    if (!active && context.navigate && context.navigate(address(next, target, q))) return
    view = next
    folderId = target
    if (next === 'search') searched = q
    else query = ''
    selected = []
    void load()
  }

  async function load(more = false) {
    loader?.abort()
    const controller = new AbortController()
    loader = controller
    if (!more) { loading = true; nextCursor = null }
    error = ''
    try {
      let page: Page
      if (view === 'office') { items = []; nextCursor = null; loading = false; return }
      const after = more ? nextCursor ?? undefined : undefined
      if (view === 'files') page = await api.get<Page>('/nodes', {parent: folderId ?? 'root', sort, order, after, limit: 200}, controller.signal)
      else if (view === 'search') page = await api.get<Page>('/search', {q: searched, after}, controller.signal)
      else if (view === 'trash') page = await api.get<Page>('/trash', {after}, controller.signal)
      else page = {...await api.get<Page>(`/${view}`, {}, controller.signal), nextCursor: null}
      if (controller.signal.aborted) return
      items = more ? [...items, ...page.items] : page.items
      nextCursor = page.nextCursor
      if (page.folder) folder = page.folder
      if (!more) selected = selected.filter(key => items.some(item => item.id === key))
      void resolveLinks(page.items)
    } catch (e) {
      if (controller.signal.aborted) return
      error = explain(e, 'Files could not be loaded. Try again.')
      if (view === 'files' && folderId) { folder = {id: folderId, name: 'Folder unavailable', path: []} }
    } finally {
      if (!controller.signal.aborted) loading = false
    }
  }

  /** Show each link's current title through its provider; an unbound or unreadable target shows as not available. */
  async function resolveLinks(nodes: Node[]) {
    const providers = bound
    const links = nodes.filter(n => n.kind === 'link' && n.target)
    // Forget earlier answers first, so a title is never shown from before access was withdrawn.
    resolved = Object.fromEntries(Object.entries(resolved).filter(([id]) => !links.some(n => n.id === id)))
    for (const node of links) {
      const provider = providerOf(node.target!.provider)
      if (!provider) { resolved = {...resolved, [node.id]: null}; continue }
      const target = await new Office(context, provider).resolve(node.target!.id).catch(() => null)
      if (providers !== bound || context.signal.aborted) return
      resolved = {...resolved, [node.id]: target}
    }
  }

  function openResource(resource: Resource) { window.location.assign(workspaceAddress(context, resource)) }

  function openLink(node: Node) {
    const target = resolved[node.id]
    if (target) openResource(target)
    else error = 'This item is not available. It may have been deleted, or you may not have access to it.'
  }

  /** The stored name is a neutral alias, never the provider's title: Files shows the title only after the provider
   * authorizes the viewer, so people who can see the folder but not the resource never learn it. */
  async function link(provider: Provider, resource: Resource, parent = 'root') {
    return api.send<Node>('POST', '/links', {parent, name: `Linked ${provider.noun.toLowerCase()}`, target: {...resource.reference, revision: null}})
  }

  async function createOffice(provider: Provider, title: string) {
    working = true
    dialogError = ''
    let resource: Resource | undefined
    try {
      resource = await new Office(context, provider).create(title)
      await link(provider, resource, view === 'files' && canEdit ? folderId ?? 'root' : 'root')
      close()
      openResource(resource)
    } catch (e) {
      if (resource) { error = `${title} was created in ${provider.label}, but it could not be added here.`; close(); openResource(resource) }
      else dialogError = explain(e, `${provider.label} could not create it. Try again.`)
    } finally { working = false }
  }

  async function importAs(provider: Provider, node: Node) {
    menu = undefined
    error = ''
    notice = `Opening ${node.name} in ${provider.label}…`
    try {
      const resource = await new Office(context, provider).import(api, node,
        done => { notice = `Opening ${node.name} in ${provider.label}… ${Math.round(done / Math.max(node.size, 1) * 100)}%` })
      await link(provider, resource, node.parent ?? 'root').catch(() => undefined)
      notice = ''
      openResource(resource)
    } catch (e) {
      notice = ''
      error = explain(e, `${node.name} could not be opened in ${provider.label}.`)
    }
  }

  async function addLink(provider: Provider, resource: Resource) {
    await act(() => link(provider, resource), `Added “${resource.title}” to My files.`, false)
  }

  async function exportCopy(provider: Provider, resource: Resource, extension: string) {
    const format = formats[provider.plugin]?.export.find(f => f.extension === extension)
    if (!format) return
    error = ''
    notice = `Saving a copy of ${resource.title}…`
    try {
      const saved = await new Office(context, provider).export(api, resource, format, 'root')
      notice = `Saved “${saved.name}” to My files.`
      void refreshUsage()
    } catch (e) { notice = ''; error = explain(e, `${resource.title} could not be saved to Files.`) }
  }

  async function probeAdministration() {
    try { await api.get('/admin/quotas', {member: context.user?.actorId}); administrator = true } catch { administrator = false }
  }

  async function refreshUsage() {
    try { usage = await api.get<Usage>('/usage') } catch { /* the meter is informative */ }
  }

  onMount(() => {
    try {
      const saved = JSON.parse(localStorage.getItem('fp.files.layout') ?? '{}')
      if (saved.layout === 'grid') layout = 'grid'
      if (['name', 'modified', 'size'].includes(saved.sort)) sort = saved.sort
      if (saved.order === 'desc') order = 'desc'
    } catch { /* optional preference */ }
    const start = parseLocation(context.location)
    view = start.view
    folderId = start.folder
    if (start.q) { searched = start.q; query = start.q }
    void load()
    void refreshUsage()
    void refreshRetention()
    window.addEventListener('focus', refreshRetention)
    void probeAdministration()
    void resumable()
    const unsubscribe = context.actions?.subscribeProviders?.('org.fuzzypeanut.files.office-editors', ids => {
      bound = PROVIDERS.filter(p => ids.includes(p.plugin))
      const providers = bound
      // Forget titles and formats before any new requests. An earlier response must not restore them.
      resolved = {}
      formats = {}
      if (dialog?.kind === 'office' && !providerOf(dialog.provider?.plugin)) close()
      for (const provider of providers) {
        new Office(context, provider).formats().then(f => {
          if (providers === bound && !context.signal.aborted) formats = {...formats, [provider.plugin]: f}
        }).catch(() => {})
      }
      if (view === 'office' && !bound.length) go('files', null)
      void resolveLinks(items)
    })
    return () => {
      window.removeEventListener('focus', refreshRetention)
      loader?.abort()
      clearTimeout(searchTimer)
      unsubscribe?.()
    }
  })

  function remember() {
    try { localStorage.setItem('fp.files.layout', JSON.stringify({layout, sort, order})) } catch { /* optional preference */ }
  }

  function changeSort(next: Sort) {
    if (sort === next) order = order === 'asc' ? 'desc' : 'asc'
    else { sort = next; order = next === 'name' ? 'asc' : 'desc' }
    remember()
    void load()
  }

  function clearSearch() {
    clearTimeout(searchTimer)
    query = ''
    if (view === 'search') go('files', null)
  }

  function runSearch() {
    clearTimeout(searchTimer)
    const term = query.trim()
    if (!term) clearSearch()
    else if (view !== 'search' || term !== searched) go('search', null, term)
    else if (loading) void load()
  }

  function onSearch() {
    clearTimeout(searchTimer)
    if (view === 'search' && query.trim() !== searched) {
      loader?.abort()
      loading = true
    }
    searchTimer = setTimeout(runSearch, 300)
  }

  // Selection: click, Ctrl/Cmd-click to toggle, Shift-click for a range.
  function choose(node: Node, event: MouseEvent | KeyboardEvent) {
    if (event.shiftKey && anchor) {
      const from = items.findIndex(item => item.id === anchor)
      const to = items.findIndex(item => item.id === node.id)
      const range = items.slice(Math.min(from, to), Math.max(from, to) + 1).map(item => item.id)
      selected = [...new Set([...selected, ...range])]
    } else {
      selected = selected.includes(node.id) ? selected.filter(key => key !== node.id) : [...selected, node.id]
      anchor = node.id
    }
  }
  function selectAll() { selected = selected.length === items.length ? [] : items.map(item => item.id) }

  async function archive(node: Node) {
    menu = undefined
    notice = `Preparing ${node.name}.zip…`
    error = ''
    try {
      const prepared = await api.send<{id: string; name: string; size: number}>('POST', '/archives', {id: node.id})
      await save(api, {name: prepared.name, size: prepared.size, path: '/archive/chunk', params: {id: prepared.id}}, context.signal,
        done => { notice = `Downloading ${prepared.name}… ${Math.round(done / Math.max(prepared.size, 1) * 100)}%` })
      notice = `${prepared.name} downloaded.`
    } catch (e) { notice = ''; error = explain(e, 'The folder could not be downloaded.') }
  }

  async function downloadRevision(node: Node, revision: number) {
    try {
      const detail = (await api.get<{items: {number: number; size: number}[]}>('/revisions', {id: node.id})).items.find(r => r.number === revision)
      await save(api, {...fileSource(node, revision), size: detail?.size ?? node.size}, context.signal)
      notice = `Version ${revision} of ${node.name} downloaded.`
    } catch (e) { error = explain(e, 'The version could not be downloaded.') }
  }

  function newVersion(node: Node) {
    menu = undefined
    versionTarget = node
    versionPicker?.click()
  }

  function open(node: Node) {
    if (view === 'trash') { show('properties', [node]); return }
    if (node.kind === 'folder') go('files', node.id)
    else if (node.kind === 'link') openLink(node)
    else if (node.preview) show('preview', [node])
    else void download([node])
  }

  function show(kind: Dialog['kind'], nodes: Node[]) {
    menu = undefined
    newMenu = false
    dialogError = ''
    nameValue = kind === 'rename' ? nodes[0].name : kind === 'folder' ? 'New folder' : ''
    dialog = {kind, nodes}
    if (kind === 'properties') void properties(nodes[0])
  }
  function close() {
    if (dialogElement?.open) dialogElement.close()
    dialog = undefined
  }

  async function properties(node: Node) {
    try {
      const detail = await api.get<Node>('/node', {id: node.id})
      if (dialog?.kind === 'properties' && dialog.nodes[0].id === node.id) dialog = {kind: 'properties', nodes: [detail]}
    } catch (e) { dialogError = explain(e) }
  }

  async function act(work: () => Promise<unknown>, done: string, refresh = true) {
    working = true
    error = ''
    notice = ''
    try {
      await work()
      notice = done
      close()
      if (refresh) { selected = []; await load(); void refreshUsage() }
    } catch (e) {
      if (dialog) dialogError = explain(e)
      else error = explain(e)
    } finally { working = false }
  }

  const revisionHeader = (node: Node) => ({'If-Match': `"${node.revision}"`})
  const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`

  function submitName() {
    if (!dialog || working) return
    const name = nameValue.trim()
    if (!name) return
    if (dialog.kind === 'office' && dialog.provider) {
      void createOffice(dialog.provider, name)
    } else if (dialog.kind === 'folder') {
      void act(() => api.send('POST', '/folders', {parent: folderId ?? 'root', name}), `Created folder “${name}”.`)
    } else if (dialog.kind === 'rename') {
      const node = dialog.nodes[0]
      void act(() => api.send('PUT', `/node?id=${node.id}`, {name}, revisionHeader(node)), `Renamed to “${name}”.`)
    }
  }

  function relocate(destination: string) {
    if (!dialog) return
    const ids = dialog.nodes.map(node => node.id)
    const copying = dialog.kind === 'copy'
    void act(() => api.send('POST', copying ? '/nodes/copy' : '/nodes/move', {ids, parent: destination}),
      `${copying ? 'Copied' : 'Moved'} ${plural(ids.length, 'item')}.`)
  }

  // External storage has no trash (PRD 0048): its items are deleted permanently after confirmation.
  const trash = (nodes: Node[]) => nodes.some(n => n.external) ? show('delete', nodes)
    : act(() => api.send('POST', '/nodes/trash', {ids: nodes.map(n => n.id)}), `Moved ${plural(nodes.length, 'item')} to the trash.`)
  const restore = (nodes: Node[]) => act(() => api.send('POST', '/nodes/restore', {ids: nodes.map(n => n.id)}), `Restored ${plural(nodes.length, 'item')}.`)
  const forever = (nodes: Node[]) => act(() => api.send('POST', '/nodes/delete', {ids: nodes.map(n => n.id)}), `Deleted ${plural(nodes.length, 'item')} forever.`)
  const empty = () => act(() => api.send('POST', '/trash/empty'), 'The trash is empty.')

  async function favorite(node: Node) {
    menu = undefined
    try {
      await api.send(node.favorite ? 'DELETE' : 'PUT', `/favorite?id=${node.id}`)
      if (view === 'favorites') await load()
      else items = items.map(item => item.id === node.id ? {...item, favorite: !node.favorite} : item)
    } catch (e) { error = explain(e) }
  }

  async function download(nodes: Node[]) {
    menu = undefined
    const files = nodes.filter(node => node.kind === 'file')
    for (const node of files) {
      notice = `Downloading ${node.name}…`
      try {
        await save(api, node, context.signal, done => { notice = `Downloading ${node.name}… ${Math.round(done / Math.max(node.size, 1) * 100)}%` })
        notice = `${node.name} downloaded.`
      } catch (e) {
        notice = ''
        error = `${node.name}: ${explain(e, 'The download failed. Try again.')}`
        return
      }
    }
  }

  // Uploads: queued per file, two at a time, resumable after a failure.
  function enqueue(files: Iterable<File>, parent = uploadTarget.id, parentName = uploadTarget.name, replace?: Node) {
    const added = [...files].map(file => ({key: crypto.randomUUID(), file, parent, parentName, name: replace?.name ?? file.name, size: file.size,
      sent: 0, status: 'queued' as const, replace: replace?.id}))
    if (!added.length) return
    tasks = [...tasks.filter(task => task.status !== 'done' && task.status !== 'cancelled'), ...added]
    pump()
  }

  function pump() {
    const running = tasks.filter(task => task.status === 'uploading').length
    for (const task of tasks.filter(t => t.status === 'queued').slice(0, Math.max(0, 2 - running))) void start(task)
  }

  function touch(task: Task) { tasks = tasks.map(t => t.key === task.key ? {...task} : t) }

  function stored(task: Task) {
    task.status = 'done'
    touch(task)
    if (view === 'files' && (folderId ?? 'root') === task.parent) void load()
    else if (view === 'recent') void load()
    void refreshUsage()
  }

  async function start(task: Task) {
    task.status = 'uploading'
    task.error = undefined
    task.controller = new AbortController()
    touch(task)
    try {
      await upload(api, task, () => touch(task))
      stored(task)
    } catch (e) {
      // cancel() marks the listed copy of this task and settles its result, so ask the shared signal.
      if (task.controller.signal.aborted) void refreshUsage()
      else {
        task.status = 'failed'
        task.error = explain(e, 'The upload stopped. Retry to continue where it left off.')
        touch(task)
      }
    } finally {
      pump()
    }
  }

  async function cancel(task: Task) {
    task.status = 'cancelled'
    task.error = undefined
    task.controller?.abort()
    touch(task)
    if (task.uploadId) await discard(task)
    void refreshUsage()
    pump()
  }

  /** Discard a cancelled upload. The service may have stored the file first, even if its answer never arrived. */
  async function discard(task: Task) {
    try { await api.send('DELETE', `/upload?id=${task.uploadId}`); return } catch { /* stored, expired or unreachable */ }
    try {
      if ((await api.get<{completed?: Node}>('/upload', {id: task.uploadId})).completed) return stored(task)
    } catch (e) {
      if (failure(e).status === 404) return
    }
    // Not discarded. Without a completion request it only waits to expire; with one, the file may still be stored.
    if (!task.completing || tasks.find(t => t.key === task.key)?.status !== 'cancelled') return
    task.error = 'Files could not confirm the cancellation. Check the folder to see whether the file was saved.'
    touch(task)
  }

  function retry(task: Task) { task.status = 'queued'; touch(task); pump() }

  /** Uploads left by an earlier session cannot continue without the file, so offer to discard them. */
  let stale: {id: string; name: string; received: number; size: number}[] = $state([])
  async function resumable() {
    try { stale = (await api.get<{items: typeof stale}>('/uploads')).items } catch { stale = [] }
  }
  async function discardStale() {
    for (const item of stale) await api.send('DELETE', `/upload?id=${item.id}`).catch(() => {})
    stale = []
    void refreshUsage()
  }

  function hasFiles(event: DragEvent) { return !!event.dataTransfer?.types.includes('Files') }
  function dragEnter(event: DragEvent) { if (hasFiles(event) && view === 'files' && canEdit) { event.preventDefault(); dragDepth++ } }
  function dragLeave(event: DragEvent) { if (hasFiles(event)) dragDepth = Math.max(0, dragDepth - 1) }
  function dragOver(event: DragEvent) { if (hasFiles(event) && view === 'files' && canEdit) { event.preventDefault(); event.dataTransfer!.dropEffect = 'copy' } }
  function drop(event: DragEvent) {
    if (!hasFiles(event) || view !== 'files' || !canEdit) return
    event.preventDefault()
    dragDepth = 0
    const target = dropTarget ? items.find(item => item.id === dropTarget) : undefined
    dropTarget = undefined
    enqueue(event.dataTransfer!.files, target?.id ?? uploadTarget.id, target?.name ?? uploadTarget.name)
  }

  async function openMenu(key: string) {
    menu = menu === key ? undefined : key
    await tick()
    document.getElementById(`${id}-menu-${key}`)?.querySelector<HTMLButtonElement>('button')?.focus()
  }
  function menuKey(event: KeyboardEvent, key: string) {
    const buttons = [...document.getElementById(`${id}-menu-${key}`)?.querySelectorAll<HTMLButtonElement>('button') ?? []]
    const index = buttons.indexOf(event.target as HTMLButtonElement)
    if (event.key === 'Escape') { menu = undefined; document.getElementById(`${id}-trigger-${key}`)?.focus(); event.stopPropagation() }
    else if (event.key === 'ArrowDown') { event.preventDefault(); buttons[(index + 1) % buttons.length]?.focus() }
    else if (event.key === 'ArrowUp') { event.preventDefault(); buttons[(index - 1 + buttons.length) % buttons.length]?.focus() }
  }
  function dismiss(event: PointerEvent) {
    const path = event.composedPath()
    if (menu && !path.some(node => node instanceof HTMLElement && node.dataset.filesMenu === menu)) menu = undefined
    if (newMenu && !path.some(node => node instanceof HTMLElement && node.dataset.filesMenu === 'new')) newMenu = false
  }
  function keys(event: KeyboardEvent) {
    if (dialog || (event.target instanceof HTMLInputElement)) return
    if (event.key === 'Delete' && selection.length && view !== 'trash' && selection.every(editable)) { event.preventDefault(); void trash(selection) }
    if ((event.ctrlKey || event.metaKey) && event.key === 'a' && items.length) { event.preventDefault(); selected = items.map(i => i.id) }
    if (event.key === 'Escape' && selected.length) selected = []
  }

  const icon = (node: Node) => node.kind === 'folder' ? FolderIcon : node.kind === 'link' ? Link2 : node.preview === 'image' ? FileImage : node.preview === 'text' || node.preview === 'pdf' ? FileText : node.preview === 'audio' ? FileAudio : node.preview === 'video' ? FileVideo : FileIcon
  const percent = (task: Task) => task.size ? Math.round(task.sent / task.size * 100) : (task.status === 'done' ? 100 : 0)
  const usedPercent = $derived(usage ? Math.min(100, Math.round((usage.used + usage.reserved) / usage.quota * 100)) : 0)
</script>

<svelte:window onpointerdown={dismiss} onkeydown={keys}/>

<div class="fp-library-workspace files-app">
  <aside class="fp-library-navigation files-sidebar" aria-label="Files">
    <div class="files-new" data-files-menu="new">
      <button type="button" class="fp-button files-button primary" data-variant="primary" aria-haspopup="menu" aria-expanded={newMenu} onclick={() => newMenu = !newMenu}>
        <Plus size={18}/> New
      </button>
      {#if newMenu}
        <div class="files-menu" role="menu" aria-label="New">
          <button type="button" role="menuitem" onclick={() => { if (view !== 'files') go('files', null); show('folder', []) }}><FolderPlus size={16}/> New folder</button>
          <button type="button" role="menuitem" onclick={() => { newMenu = false; picker?.click() }}><Upload size={16}/> Upload files</button>
          {#each bound as provider (provider.plugin)}
            <button type="button" role="menuitem" onclick={() => { show('office', []); nameValue = `Untitled ${provider.noun.toLowerCase()}`; dialog = {kind: 'office', nodes: [], provider} }}>
              <FileText size={16}/> New {provider.noun.toLowerCase()}</button>
          {/each}
        </div>
      {/if}
    </div>
    <nav class="files-views" aria-label="File views">
      {#each shownViews as item (item.id)}
        {@const here = view === 'files' && folder.shared ? item.id === 'shared' : view === item.id}
        <button type="button" class:current={here} aria-current={here ? 'page' : undefined} onclick={() => go(item.id, null)}>
          <item.icon size={18}/> <span>{item.label}</span>
        </button>
      {/each}
    </nav>
    <button type="button" class="files-settings-button" onclick={() => show('settings', [])}><Gear size={17}/> Settings</button>
    <Devices {context}/>
    {#if administrator}
      <button type="button" class="files-settings-button files-admin-button" onclick={() => show('admin', [])}><HardDrive size={17}/> Storage administration</button>
    {/if}
    {#if usage}
      <div class="files-usage" role="group" aria-label="Storage">
        <div class="files-meter" role="meter" aria-label="Storage used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={usedPercent}>
          <span style:width="{usedPercent}%"></span>
        </div>
        <p>{size(usage.used)} of {size(usage.quota)} used{#if usage.reserved} · {size(usage.reserved)} uploading{/if}</p>
      </div>
    {/if}
  </aside>

  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <main class="fp-library files-main" class:dragging={dragDepth > 0} aria-labelledby="{id}-heading"
    ondragenter={dragEnter} ondragleave={dragLeave} ondragover={dragOver} ondrop={drop}>
    <header class="files-header">
      {#if view === 'files' && folder.path.length}
        <nav class="files-crumbs" aria-label="Folder path">
          <ol>
            {#if folder.shared}
              <li><button type="button" onclick={() => go('shared', null)}>Shared with me</button></li>
            {:else}
              <li><button type="button" onclick={() => go('files', null)}>My files</button></li>
            {/if}
            {#each folder.path.slice(0, -1) as crumb (crumb.id)}
              <li><ChevronRight size={15} aria-hidden="true"/><button type="button" onclick={() => go('files', crumb.id)}>{crumb.name}</button></li>
            {/each}
            <li><ChevronRight size={15} aria-hidden="true"/><span aria-current="page">{folder.name}</span></li>
          </ol>
        </nav>
      {/if}
      <h1 id="{id}-heading">{heading}</h1>
      <div class="files-header-actions">
        {#if view === 'files' && folder.access && folder.access !== 'owner'}
          <span class="files-role-badge">{folder.access === 'editor' ? 'You can edit' : 'View only'}</span>
        {/if}
        {#if view === 'files' && canEdit}
          <button type="button" class="fp-button files-button" onclick={() => show('folder', [])}><FolderPlus size={17}/> <span>New folder</span></button>
          <button type="button" class="fp-button files-button" onclick={() => picker?.click()}><Upload size={17}/> <span>Upload</span></button>
        {:else if view === 'trash' && items.length}
          <button type="button" class="fp-button files-button danger" data-variant="destructive" onclick={() => show('empty', [])}><Trash2 size={17}/> Empty trash</button>
        {/if}
      </div>
    </header>

    <div class="fp-toolbar fp-library-toolbar files-toolbar">
      <label class="fp-library-search files-search">
        <Search size={17}/><span class="visually-hidden">Search your files and folders by name</span>
        <input class="fp-input" type="search" placeholder="Search my files" maxlength="200" bind:value={query} oninput={onSearch}
          onkeydown={event => { if (event.key === 'Enter') runSearch() }}/>
      </label>
      {#if query}<button type="button" class="fp-button" onclick={clearSearch}>Clear search</button>{/if}
      {#if view === 'files'}
        <div class="files-sort" role="group" aria-label="Sort">
          {#each [['name', 'Name'], ['modified', 'Modified'], ['size', 'Size']] as [key, label] (key)}
            <button type="button" class="files-chip" aria-pressed={sort === key} onclick={() => changeSort(key as Sort)}>
              {label}{#if sort === key}{#if order === 'asc'}<ArrowUp size={14} aria-label="ascending"/>{:else}<ArrowDown size={14} aria-label="descending"/>{/if}{/if}
            </button>
          {/each}
        </div>
      {/if}
      <div class="files-layout" role="group" aria-label="Layout">
        <button type="button" class="files-icon" aria-label="List view" title="List view" aria-pressed={layout === 'list'} onclick={() => { layout = 'list'; remember() }}><List size={17}/></button>
        <button type="button" class="files-icon" aria-label="Grid view" title="Grid view" aria-pressed={layout === 'grid'} onclick={() => { layout = 'grid'; remember() }}><LayoutGrid size={17}/></button>
      </div>
    </div>

    {#if selection.length}
      <div class="files-bulk" role="toolbar" aria-label="Selected items">
        <button type="button" class="files-icon" aria-label="Clear selection" title="Clear selection" onclick={() => selected = []}><X size={17}/></button>
        <strong>{plural(selection.length, 'selected', 'selected')}</strong>
        {#if view === 'trash'}
          <button type="button" class="fp-button files-button" disabled={working} onclick={() => restore(selection)}><RotateCcw size={16}/> Restore</button>
          <button type="button" class="fp-button files-button danger" data-variant="destructive" disabled={working} onclick={() => show('delete', selection)}><Trash2 size={16}/> Delete forever</button>
        {:else}
          {#if selection.some(n => n.kind === 'file')}
            <button type="button" class="fp-button files-button" onclick={() => download(selection)}><Download size={16}/> Download</button>
          {/if}
          {#if selection.every(editable)}<button type="button" class="fp-button files-button" onclick={() => show('move', selection)}><FolderInput size={16}/> Move</button>{/if}
          <button type="button" class="fp-button files-button" onclick={() => show('copy', selection)}><Copy size={16}/> Copy</button>
          {#if selection.every(editable)}<button type="button" class="fp-button files-button" disabled={working} onclick={() => trash(selection)}><Trash2 size={16}/> {selection.some(n => n.external) ? 'Delete permanently' : 'Move to trash'}</button>{/if}
        {/if}
      </div>
    {/if}

    {#if noticeUntil}
      <div class="files-banner" role="status">
        <span>Your administrator shortened file retention. Automatic cleanup under the new limits can start
          on {new Date(noticeUntil).toLocaleString()}. Review your trash and older versions.</span>
        <button type="button" class="fp-button files-button" onclick={() => show('settings', [])}>Review limits</button>
        <button type="button" class="fp-button files-button" disabled={acknowledging} onclick={acknowledgeNotice}>Dismiss notice</button>
      </div>
    {/if}
    {#if stale.length}
      <div class="files-banner" role="status">
        <span>{plural(stale.length, 'unfinished upload')} from an earlier session cannot continue without the original file.</span>
        <button type="button" class="fp-button files-button" onclick={discardStale}>Discard</button>
      </div>
    {/if}
    {#if error}<div class="fp-status files-error" role="alert" data-kind="error"><span>{error}</span><button type="button" class="fp-button files-button" onclick={() => load()}>Refresh</button></div>{/if}
    {#if notice}<p class="files-notice" role="status">{notice}</p>{/if}

    <section class="files-body" aria-busy={loading} aria-label={heading}>
      {#if view === 'office'}
        <OfficeView {context} providers={bound} {formats} onopen={openResource} onlink={addLink} onexport={exportCopy}/>
      {:else if loading}
        <p class="files-status" role="status">Loading…</p>
      {:else if !items.length && !error}
        <div class="fp-status files-empty" data-kind="empty">
          <span class="files-glyph">{#if view === 'files'}<FolderIcon size={26}/>{:else if current}<current.icon size={26}/>{:else}<Search size={26}/>{/if}</span>
          <h2>{view === 'search' ? 'No matching files' : view === 'files' && folderId ? 'This folder is empty' : 'Nothing here yet'}</h2>
          <p>{view === 'search' ? 'Try a different name.' : current?.empty}</p>
          {#if view === 'files' && canEdit}<button type="button" class="fp-button files-button primary" data-variant="primary" onclick={() => picker?.click()}><Upload size={17}/> Upload files</button>{/if}
        </div>
      {:else if items.length}
        {#if layout === 'list'}
          <div class="files-row files-row-head">
            <input type="checkbox" aria-label="Select all" checked={selected.length === items.length} indeterminate={!!selected.length && selected.length < items.length} onchange={selectAll}/>
            <span>Name</span>
            <span class="files-col-meta">{view === 'trash' ? 'Deleted' : view === 'search' ? 'Location' : 'Modified'}</span>
            <span class="files-col-size">Size</span>
            <span></span>
          </div>
        {/if}
        <ul class="files-items" class:grid={layout === 'grid'} aria-label="Items">
          {#each items as node (node.id)}
            {@const Icon = icon(node)}
            <li class="files-row" class:selected={selected.includes(node.id)} class:drop={dropTarget === node.id}
              ondragenter={event => { if (node.kind === 'folder' && view === 'files' && editable(node) && hasFiles(event)) dropTarget = node.id }}
              ondragleave={event => { if (dropTarget === node.id && !(event.currentTarget as HTMLElement).contains(event.relatedTarget as globalThis.Node)) dropTarget = undefined }}>
              <input type="checkbox" aria-label={`Select ${node.name}`} checked={selected.includes(node.id)} onclick={event => choose(node, event)}/>
              <button type="button" class="files-open" ondblclick={() => open(node)} onclick={event => {
                if (event.shiftKey || event.ctrlKey || event.metaKey) choose(node, event); else open(node)
              }} title={node.kind === 'folder' ? `Open ${node.name}` : node.preview ? `Preview ${node.name}` : `Download ${node.name}`}>
                {#if layout === 'grid'}
                  <span class="files-thumb">{#if node.preview === 'image' && node.size <= 4 * 1024 * 1024}<Thumb {api} {node}/>{:else}<Icon size={34}/>{/if}</span>
                {:else}
                  <span class="files-glyph small" class:folder={node.kind === 'folder'}><Icon size={17}/></span>
                {/if}
                <span class="files-name">{node.kind === 'link' && resolved[node.id] ? resolved[node.id]!.title : node.name}{#if node.shared}<Users size={14} class="files-shared-mark" aria-label="Shared"/>{/if}{#if node.external && node.parent === null}<Cloud size={14} class="files-external-mark" aria-label="External storage"/>{/if}</span>
                {#if node.kind === 'link' && resolved[node.id] === null}<span class="files-role-badge small">Not available</span>{/if}
                {#if node.access !== 'owner' && view !== 'files'}<span class="files-role-badge small">{node.access === 'editor' ? 'Editor' : 'Viewer'}</span>{/if}
              </button>
              <span class="files-col-meta">{view === 'trash' && node.trashedAt ? when(node.trashedAt, true) : view === 'search' ? node.location : when(node.updatedAt, true)}</span>
              <span class="files-col-size">{node.kind === 'file' ? size(node.size) : '—'}</span>
              <div class="files-actions" data-files-menu={node.id}>
                {#if view !== 'trash'}
                  <button type="button" class="files-icon star" aria-pressed={node.favorite} aria-label={node.favorite ? `Remove ${node.name} from favorites` : `Add ${node.name} to favorites`}
                    title={node.favorite ? 'Remove from favorites' : 'Add to favorites'} onclick={() => favorite(node)}><Star size={16} fill={node.favorite ? 'currentColor' : 'none'}/></button>
                {/if}
                <button type="button" class="files-icon" id="{id}-trigger-{node.id}" aria-haspopup="menu" aria-expanded={menu === node.id}
                  aria-label={`Actions for ${node.name}`} title="Actions" onclick={() => openMenu(node.id)}><Ellipsis size={18}/></button>
                {#if menu === node.id}
                  <div class="files-menu" id="{id}-menu-{node.id}" role="menu" tabindex="-1" aria-label={`Actions for ${node.name}`} onkeydown={event => menuKey(event, node.id)}>
                    {#if view === 'trash'}
                      <button type="button" role="menuitem" onclick={() => restore([node])}><RotateCcw size={16}/> Restore</button>
                      <button type="button" role="menuitem" onclick={() => show('properties', [node])}><Info size={16}/> Properties</button>
                      <button type="button" role="menuitem" class="danger" onclick={() => show('delete', [node])}><Trash2 size={16}/> Delete forever</button>
                    {:else}
                      {#if node.kind === 'folder'}
                        <button type="button" role="menuitem" onclick={() => open(node)}><FolderIcon size={16}/> Open</button>
                        <button type="button" role="menuitem" onclick={() => archive(node)}><FileArchive size={16}/> Download as ZIP</button>
                      {:else if node.kind === 'link'}
                        {#if resolved[node.id]}<button type="button" role="menuitem" onclick={() => openLink(node)}><Link2 size={16}/> Open in {providerOf(node.target?.provider)?.label}</button>{/if}
                      {:else}
                        {#each bound.filter(p => importable(node, formats[p.plugin])) as provider (provider.plugin)}
                          <button type="button" role="menuitem" onclick={() => importAs(provider, node)}><FileText size={16}/> Open as {provider.noun.toLowerCase()}</button>
                        {/each}
                        {#if node.preview}<button type="button" role="menuitem" onclick={() => show('preview', [node])}><Eye size={16}/> Preview</button>{/if}
                        <button type="button" role="menuitem" onclick={() => download([node])}><Download size={16}/> Download</button>
                        <button type="button" role="menuitem" onclick={() => show('versions', [node])}><History size={16}/> Version history</button>
                        {#if editable(node)}<button type="button" role="menuitem" onclick={() => newVersion(node)}><FileUp size={16}/> Upload new version</button>{/if}
                      {/if}
                      {#if node.access === 'owner'}
                        <button type="button" role="menuitem" onclick={() => show('share', [node])}><Share2 size={16}/> Share</button>
                      {/if}
                      {#if view !== 'files' && node.access === 'owner'}
                        <button type="button" role="menuitem" onclick={() => go('files', node.parent)}><FolderInput size={16}/> Show in folder</button>
                      {/if}
                      {#if editable(node)}
                        <button type="button" role="menuitem" onclick={() => show('rename', [node])}><Pencil size={16}/> Rename</button>
                        <button type="button" role="menuitem" onclick={() => show('move', [node])}><FolderInput size={16}/> Move</button>
                      {/if}
                      <button type="button" role="menuitem" onclick={() => show('copy', [node])}><Copy size={16}/> Make a copy</button>
                      <button type="button" role="menuitem" onclick={() => show('properties', [node])}><Info size={16}/> Properties</button>
                      {#if editable(node)}
                        <button type="button" role="menuitem" class="danger" onclick={() => trash([node])}><Trash2 size={16}/> {node.external ? 'Delete permanently' : 'Move to trash'}</button>
                      {/if}
                    {/if}
                  </div>
                {/if}
              </div>
            </li>
          {/each}
        </ul>
        {#if nextCursor}
          <div class="files-more"><button type="button" class="fp-button files-button" onclick={() => load(true)}>Load more</button></div>
        {/if}
      {/if}
    </section>
    {#if view === 'search' && bound.length}
      <section class="files-body" aria-label="Results in other applications">
        <OfficeView {context} providers={bound} {formats} query={searched} onopen={openResource} onlink={addLink} onexport={exportCopy}/>
      </section>
    {/if}
    {#if dragDepth > 0}
      <div class="files-dropzone" aria-hidden="true"><Upload size={30}/><p>Drop files to upload to {dropTarget ? items.find(i => i.id === dropTarget)?.name : uploadTarget.name}</p></div>
    {/if}
  </main>

  <input bind:this={picker} class="visually-hidden" type="file" multiple tabindex="-1" aria-hidden="true"
    onchange={event => { const input = event.currentTarget; enqueue(input.files ?? []); input.value = '' }}/>
  <input bind:this={versionPicker} class="visually-hidden files-version-input" type="file" tabindex="-1" aria-hidden="true"
    onchange={event => {
      const input = event.currentTarget
      if (versionTarget && input.files?.length) enqueue([input.files[0]], versionTarget.parent ?? 'root', 'a new version', versionTarget)
      input.value = ''
    }}/>

  {#if tasks.length}
    <section class="files-uploads" aria-label="Uploads">
      <header>
        <h2>{active ? `Uploading ${plural(tasks.filter(t => t.status === 'uploading' || t.status === 'queued').length, 'file')}` : 'Uploads'}</h2>
        {#if !active}<button type="button" class="files-icon" aria-label="Close uploads" title="Close" onclick={() => tasks = []}><X size={17}/></button>{/if}
      </header>
      <ul>
        {#each tasks as task (task.key)}
          <li>
            <div class="files-task">
              <span class="files-task-name">{task.name}</span>
              <span class="files-task-state">
                {#if task.status === 'uploading'}{percent(task)}%{:else if task.status === 'queued'}Waiting{:else if task.status === 'done'}{task.replace ? 'New version uploaded' : `Uploaded to ${task.parentName}`}{:else if task.status === 'cancelled'}{task.error ?? 'Cancelled'}{:else}{task.error}{/if}
              </span>
            </div>
            <progress max="100" value={percent(task)} aria-label={`${task.name} upload progress`}></progress>
            <div class="files-task-actions">
              {#if task.status === 'uploading' || task.status === 'queued'}
                <button type="button" class="fp-button files-button small" onclick={() => cancel(task)}>Cancel</button>
              {:else if task.status === 'failed'}
                <button type="button" class="fp-button files-button small" onclick={() => retry(task)}>Retry</button>
                <button type="button" class="fp-button files-button small" onclick={() => cancel(task)}>Discard</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  {#if dialog && (dialog.kind === 'move' || dialog.kind === 'copy')}
    <FolderPicker {api} mode={dialog.kind} nodes={dialog.nodes} {working} error={dialogError} onchoose={relocate} oncancel={() => dialog = undefined}/>
  {:else if dialog?.kind === 'share'}
    <Share {api} node={dialog.nodes[0]} onclose={changed => { dialog = undefined; if (changed) void load() }}/>
  {:else if dialog?.kind === 'versions'}
    <Versions {api} node={dialog.nodes[0]} ondownload={revision => downloadRevision(dialog!.nodes[0], revision)}
      onclose={changed => { dialog = undefined; if (changed) void load() }}/>
  {:else if dialog?.kind === 'settings'}
    <SettingsDialog {api} {usage} onclose={() => { dialog = undefined; void load() }}/>
  {:else if dialog?.kind === 'admin'}
    <AdminDialog {api} onclose={() => { dialog = undefined; void refreshUsage() }}/>
  {:else if dialog?.kind === 'preview'}
    <Preview {api} node={dialog.nodes[0]} signal={context.signal} onclose={() => dialog = undefined} ondownload={() => download(dialog!.nodes)}/>
  {:else if dialog}
    <dialog bind:this={dialogElement} aria-labelledby="{id}-dialog" onclose={() => dialog = undefined}>
      <form method="dialog" onsubmit={event => {
        event.preventDefault()
        if (!dialog) return
        if (dialog.kind === 'folder' || dialog.kind === 'rename' || dialog.kind === 'office') submitName()
        else if (dialog.kind === 'delete') void forever(dialog.nodes)
        else if (dialog.kind === 'empty') void empty()
        else close()
      }}>
        {#if dialog.kind === 'folder' || dialog.kind === 'rename' || dialog.kind === 'office'}
          <h2 id="{id}-dialog">{dialog.kind === 'office' ? `New ${dialog.provider?.noun.toLowerCase()}` : dialog.kind === 'folder' ? 'New folder' : 'Rename'}</h2>
          <label class="files-field">Name <input required maxlength="255" bind:value={nameValue} aria-invalid={!!dialogError}/></label>
        {:else if dialog.kind === 'delete'}
          <h2 id="{id}-dialog">Delete forever?</h2>
          <p>{dialog.nodes.length === 1 ? `“${dialog.nodes[0].name}”` : plural(dialog.nodes.length, 'item')} and everything inside will be deleted permanently.{#if dialog.nodes.some(n => n.external)} External storage has no trash.{/if} This cannot be undone.</p>
        {:else if dialog.kind === 'empty'}
          <h2 id="{id}-dialog">Empty trash?</h2>
          <p>All {plural(items.length, 'item')} in the trash will be deleted permanently. This cannot be undone.</p>
        {:else if dialog.kind === 'properties'}
          {@const node = dialog.nodes[0]}
          <h2 id="{id}-dialog">{node.name}</h2>
          <dl class="files-properties">
            <dt>Type</dt><dd>{node.kind === 'link' ? `Link to ${providerOf(node.target?.provider)?.label ?? 'another application'}` : typeLabel(node)}</dd>
            {#if node.source}<dt>Source</dt><dd>{node.source.label}</dd>{/if}
            {#if node.kind === 'file'}<dt>Size</dt><dd>{size(node.size)} ({node.size.toLocaleString()} bytes)</dd>{/if}
            <dt>Location</dt><dd>{node.path ? ['My files', ...node.path.map(p => p.name)].join(' / ') : '…'}</dd>
            <dt>Created</dt><dd>{when(node.createdAt)}</dd>
            <dt>Modified</dt><dd>{when(node.updatedAt)}</dd>
            {#if node.trashedAt}<dt>Moved to trash</dt><dd>{when(node.trashedAt)}</dd>{/if}
            {#if node.checksum}<dt>Checksum</dt><dd class="files-checksum">{node.checksum}</dd>{/if}
          </dl>
        {/if}
        {#if dialogError}<p class="files-dialog-error" role="alert">{dialogError}</p>{/if}
        <footer>
          {#if dialog.kind === 'properties'}
            <button type="submit" class="fp-button files-button primary" data-variant="primary">Close</button>
          {:else}
            <button type="button" class="fp-button files-button" onclick={close}>Cancel</button>
            <button type="submit" class="fp-button files-button" data-variant={dialog.kind === 'folder' || dialog.kind === 'rename' || dialog.kind === 'office' ? 'primary' : undefined}
              class:danger={dialog.kind === 'delete' || dialog.kind === 'empty'} disabled={working || ((dialog.kind === 'folder' || dialog.kind === 'rename' || dialog.kind === 'office') && !nameValue.trim())}>
              {dialog.kind === 'folder' || dialog.kind === 'office' ? 'Create' : dialog.kind === 'rename' ? 'Rename' : dialog.kind === 'empty' ? 'Empty trash' : 'Delete forever'}
            </button>
          {/if}
        </footer>
      </form>
    </dialog>
  {/if}
</div>
