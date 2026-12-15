<script lang="ts">
  // PDF preview (PRD 0047 R4) under the unchanged Shell CSP: pdf.js parses the verified bytes in this module (its
  // worker code runs on the page through a loopback port, as no worker source is allowed) and paints each page to a
  // canvas. PDF scripting, forms and links are not used; nothing is fetched.
  import {onDestroy, onMount, tick} from 'svelte'
  import {ChevronLeft, ChevronRight} from '@lucide/svelte'
  import 'pdfjs-dist/build/pdf.worker.mjs'
  import {getDocument, VerbosityLevel, type PDFDocumentLoadingTask, type PDFDocumentProxy, type RenderTask} from 'pdfjs-dist'

  let {data, name, onerror}: {data: Uint8Array<ArrayBuffer>; name: string; onerror: (error: unknown) => void} = $props()
  let canvas: HTMLCanvasElement | undefined = $state()
  let frame: HTMLDivElement | undefined = $state()
  let pdf: PDFDocumentProxy | undefined = $state.raw()
  let page = $state(1)
  let rendering: RenderTask | undefined
  let task: PDFDocumentLoadingTask | undefined

  async function draw(number: number) {
    if (!pdf || !canvas) return
    rendering?.cancel()
    const current = await pdf.getPage(number)
    const natural = current.getViewport({scale: 1})
    // Fit the whole page in the preview, below the page controls, so they stay in view.
    const body = frame?.parentElement
    const width = Math.max(200, (body?.clientWidth ?? 800) - 32)
    const height = Math.max(200, (body?.clientHeight ?? 600) - 32 - (frame?.querySelector('nav')?.offsetHeight ?? 40) - 10)
    const ratio = window.devicePixelRatio || 1
    const viewport = current.getViewport({scale: Math.min(4, width / natural.width, height / natural.height) * ratio})
    canvas.width = Math.floor(viewport.width)
    canvas.height = Math.floor(viewport.height)
    canvas.style.width = `${Math.floor(viewport.width / ratio)}px`
    rendering = current.render({canvas, viewport})
    try { await rendering.promise } catch (error) {
      if ((error as {name?: string})?.name !== 'RenderingCancelledException') throw error
    }
  }

  onMount(() => {
    void (async () => {
      try {
        // A copy: pdf.js takes ownership of the buffer it is given.
        task = getDocument({data: data.slice(), verbosity: VerbosityLevel.ERRORS, useWasm: false, disableWorkerRendering: true,
          enableXfa: false, disableFontFace: true, useSystemFonts: false, stopAtErrors: false})
        const loaded = await task.promise
        if (task.destroyed) return
        pdf = loaded
        await tick()
        await draw(1)
      } catch (error) { onerror(error) }
    })()
  })

  onDestroy(() => { rendering?.cancel(); void task?.destroy() })

  async function go(number: number) {
    if (!pdf || number < 1 || number > pdf.numPages) return
    page = number
    try { await draw(number) } catch (error) { onerror(error) }
  }
</script>

<div class="files-preview-pdf" bind:this={frame}>
  {#if pdf}
    <nav class="files-preview-pages" aria-label="Pages">
      <button type="button" class="files-icon" aria-label="Previous page" disabled={page <= 1} onclick={() => go(page - 1)}><ChevronLeft size={18}/></button>
      <span role="status">Page {page} of {pdf.numPages}</span>
      <button type="button" class="files-icon" aria-label="Next page" disabled={page >= pdf.numPages} onclick={() => go(page + 1)}><ChevronRight size={18}/></button>
    </nav>
  {:else}
    <p role="status">Loading preview…</p>
  {/if}
  <div role="img" aria-label={`Page ${page} of ${name}`}><canvas bind:this={canvas}></canvas></div>
</div>
