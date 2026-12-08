import {mount as mountComponent, unmount} from 'svelte'
import Files from './Files.svelte'
import type {Context} from './types'

declare const filesStyles: string

export async function mount(target: HTMLElement, context: Context) {
  const stylesheet = new CSSStyleSheet()
  stylesheet.replaceSync(filesStyles)
  const document = target.ownerDocument
  const detach = () => {
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter(sheet => sheet !== stylesheet)
  }
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, stylesheet]
  try {
    const instance = mountComponent(Files, {target, props: {context}})
    return {async unmount() { try { await unmount(instance) } finally { detach() } }}
  } catch (error) {
    detach()
    throw error
  }
}
