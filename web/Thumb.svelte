<script lang="ts">
  import {onMount} from 'svelte'
  import {content, type Api} from './api'
  import {decode, THUMBNAIL} from './pixels'
  import type {Node} from './types'

  let {api, node}: {api: Api; node: Node} = $props()
  let canvas: HTMLCanvasElement | undefined = $state()
  let failed = $state(false)

  // Images are decoded from verified bytes and painted to a canvas: the Shell CSP allows no blob or data images.
  onMount(() => {
    const controller = new AbortController()
    void (async () => {
      try {
        const parts = await content(api, node, controller.signal)
        const bitmap = await decode(parts, node.contentType, THUMBNAIL, controller.signal)
        if (!canvas || controller.signal.aborted) { bitmap.close(); return }
        const scale = Math.min(1, 320 / Math.max(bitmap.width, bitmap.height))
        canvas.width = Math.max(1, Math.round(bitmap.width * scale))
        canvas.height = Math.max(1, Math.round(bitmap.height * scale))
        canvas.getContext('2d')?.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
        bitmap.close()
      } catch { failed = true }
    })()
    return () => controller.abort()
  })
</script>

{#if !failed}<canvas bind:this={canvas} class="files-thumb-image" aria-hidden="true"></canvas>{/if}
