<script lang="ts">
  import {onMount, tick} from 'svelte'
  import {Download, X} from '@lucide/svelte'
  import {content, explain, size, type Api} from './api'
  import type {Node} from './types'

  let {api, node, signal, onclose, ondownload}: {api: Api; node: Node; signal: AbortSignal; onclose: () => void; ondownload: () => void} = $props()
  const TEXT_LIMIT = 1024 * 1024
  let element: HTMLDialogElement | undefined = $state()
  let canvas: HTMLCanvasElement | undefined = $state()
  let text: string | undefined = $state()
  let truncated = $state(false)
  let loading = $state(true)
  let error = $state('')

  onMount(() => {
    element?.showModal()
    const controller = new AbortController()
    const stop = () => controller.abort()
    signal.addEventListener('abort', stop, {once: true})
    void (async () => {
      try {
        if (node.preview === 'image') {
          const parts = await content(api, node, controller.signal)
          const bitmap = await createImageBitmap(new Blob(parts, {type: node.contentType}))
          loading = false
          await tick()
          if (!canvas) return
          canvas.width = bitmap.width
          canvas.height = bitmap.height
          canvas.getContext('2d')?.drawImage(bitmap, 0, 0)
          bitmap.close()
        } else {
          const parts = await content(api, node, controller.signal, TEXT_LIMIT)
          const joined = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
          let at = 0
          for (const part of parts) { joined.set(part, at); at += part.length }
          truncated = node.size > TEXT_LIMIT
          // Shown as text only: markup is never rendered.
          text = new TextDecoder('utf-8', {fatal: false}).decode(joined.subarray(0, TEXT_LIMIT))
          loading = false
        }
      } catch (e) {
        loading = false
        error = explain(e, 'This file could not be previewed. Download it instead.')
      }
    })()
    return () => { controller.abort(); signal.removeEventListener('abort', stop) }
  })
</script>

<dialog bind:this={element} class="files-preview" aria-label={`Preview of ${node.name}`} onclose={onclose}>
  <header>
    <h2>{node.name}</h2>
    <span class="files-preview-size">{size(node.size)}</span>
    <button type="button" class="fp-button files-button" onclick={ondownload}><Download size={16}/> Download</button>
    <button type="button" class="files-icon" aria-label="Close preview" title="Close" onclick={() => element?.close()}><X size={18}/></button>
  </header>
  <div class="files-preview-body">
    {#if loading}
      <p role="status">Loading preview…</p>
    {:else if error}
      <p role="alert">{error}</p>
    {:else if node.preview === 'image'}
      <div class="files-preview-image" role="img" aria-label={node.name}><canvas bind:this={canvas}></canvas></div>
    {:else}
      {#if truncated}<p class="files-preview-note">Showing the first 1 MB. Download the file to see all of it.</p>{/if}
      <pre>{text}</pre>
    {/if}
  </div>
</dialog>
