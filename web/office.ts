// Consumer of the common Office resources interface (contracts/capabilities/office-resources.openapi.json).
// Each Office application provides it under its own capability identifier; Files never stores Office state.
import {Api, CHUNK, sha256} from './api'
import type {Context, Node} from './types'

export type Provider = {plugin: string; capability: string; label: string; noun: string}
export const PROVIDERS: Provider[] = [
  {plugin: 'org.fuzzypeanut.documents', capability: 'org.fuzzypeanut.documents.resources', label: 'Documents', noun: 'Document'},
  {plugin: 'org.fuzzypeanut.spreadsheets', capability: 'org.fuzzypeanut.spreadsheets.resources', label: 'Spreadsheets', noun: 'Spreadsheet'},
  {plugin: 'org.fuzzypeanut.presentations', capability: 'org.fuzzypeanut.presentations.resources', label: 'Presentations', noun: 'Presentation'},
]

export type Reference = {provider: string; organization: string; id: string; revision: number | null}
export type Resource = {reference: Reference; title: string; kind: 'document' | 'spreadsheet' | 'presentation'; updatedAt: string
  access: 'owner' | 'editor' | 'commenter' | 'viewer'; open: string}
export type Format = {contentType: string; extension: string; maxBytes: number}
export type Formats = {import: Format[]; export: Format[]}

/** Requests to one bound provider's route with the member's session; the Gateway authorizes each one. */
export class Office {
  constructor(readonly context: Context, readonly provider: Provider) {}

  private async call<T>(method: string, path: string, init: {body?: BodyInit; json?: unknown; headers?: Record<string, string>; signal?: AbortSignal} = {}): Promise<T> {
    const headers: Record<string, string> = {Accept: 'application/json', 'X-FP-Organization': this.context.organization, ...init.headers}
    let body = init.body
    if (init.json !== undefined) { headers['Content-Type'] = 'application/json'; body = JSON.stringify(init.json) }
    if (body instanceof ArrayBuffer) headers['Content-Type'] = 'application/octet-stream'
    const signal = init.signal ? AbortSignal.any([init.signal, this.context.signal]) : this.context.signal
    const response = await fetch(`/api/v1/plugins/${this.provider.plugin}${path}`, {method, headers, body, credentials: 'same-origin',
      redirect: 'error', cache: 'no-store', signal})
    if (!response.ok) {
      const error = await response.json().catch(() => null)
      throw {status: response.status, code: typeof error?.code === 'string' ? error.code : undefined}
    }
    return response.json() as Promise<T>
  }

  list(q = '', after?: string, signal?: AbortSignal) {
    const query = new URLSearchParams({limit: '50'})
    if (q) query.set('q', q)
    if (after) query.set('after', after)
    return this.call<{items: Resource[]; nextCursor: string | null}>('GET', `/resources?${query}`, {signal})
  }
  resolve(id: string, signal?: AbortSignal) { return this.call<Resource>('GET', `/resources/resolve?id=${encodeURIComponent(id)}`, {signal}) }
  formats() { return this.call<Formats>('GET', '/resources/formats') }
  create(title: string) { return this.call<Resource>('POST', '/resources', {json: {title}, headers: {'Idempotency-Key': crypto.randomUUID()}}) }

  /** Import a stored file as a new resource: verified chunks from Files are written into a resumable provider import. */
  async import(files: Api, node: Node, progress?: (done: number) => void): Promise<Resource> {
    const title = node.name.replace(/\.[^.]+$/, '') || node.name
    const begun = await this.call<{id: string; received: number}>('POST', '/imports',
      {json: {name: node.name, size: node.size, contentType: node.contentType, title}, headers: {'Idempotency-Key': crypto.randomUUID()}})
    try {
      let offset = begun.received
      while (offset < node.size) {
        const part = await files.get<{data: string}>('/content/chunk', {id: node.id, seq: Math.floor(offset / CHUNK)})
        const data = decode(part.data)
        const stored = await this.call<{received: number}>('PUT', `/import?id=${begun.id}&offset=${offset}&sha256=${await sha256(data)}`, {body: data})
        offset = stored.received
        progress?.(offset)
      }
      return await this.call<Resource>('POST', `/import/complete?id=${begun.id}`)
    } catch (error) {
      await this.call('DELETE', `/import?id=${begun.id}`).catch(() => {})
      throw error
    }
  }

  /** Render a resource and save the copy into a Files folder, verifying the provider's digest before committing. */
  async export(files: Api, resource: Resource, format: Format, parent: string, progress?: (done: number) => void): Promise<Node> {
    const prepared = await this.call<{id: string; name: string; size: number; chunks: number; sha256: string}>('POST', '/exports',
      {json: {id: resource.reference.id, contentType: format.contentType}})
    const parts: ArrayBuffer[] = []
    for (let seq = 0; seq < prepared.chunks; seq++) {
      parts.push(decode((await this.call<{data: string}>('GET', `/export/chunk?id=${prepared.id}&seq=${seq}`)).data))
    }
    const whole = await new Blob(parts).arrayBuffer()
    if (whole.byteLength !== prepared.size || await sha256(whole) !== prepared.sha256) throw {code: 'CHECKSUM_MISMATCH'}
    const begun = await files.send<{id: string}>('POST', '/uploads', {parent, name: prepared.name, size: whole.byteLength,
      source: {provider: this.provider.plugin, label: `Exported from ${this.provider.label}`}})
    try {
      for (let offset = 0; offset < whole.byteLength; offset += CHUNK) {
        const data = whole.slice(offset, offset + CHUNK)
        await files.chunk(`/upload?id=${begun.id}&offset=${offset}&sha256=${await sha256(data)}`, data)
        progress?.(Math.min(whole.byteLength, offset + CHUNK))
      }
      return await files.send<Node>('POST', `/upload/complete?id=${begun.id}`)
    } catch (error) {
      await files.send('DELETE', `/upload?id=${begun.id}`).catch(() => {})
      throw error
    }
  }
}

function decode(base64: string): ArrayBuffer {
  const binary = atob(base64)
  const out = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i)
  return out.buffer
}

/** The workspace address of a provider's resource; the Shell authorizes and mounts the provider normally. */
export function workspaceAddress(context: Context, resource: Resource): string {
  return `/apps/${encodeURIComponent(context.organization)}/${resource.reference.provider}${resource.open}`
}

/** Whether a stored file matches one of the provider's import formats by extension and size. */
export function importable(node: Node, formats: Formats | undefined): boolean {
  if (!formats || node.kind !== 'file') return false
  const name = node.name.toLowerCase()
  return formats.import.some(f => name.endsWith(f.extension) && node.size <= f.maxBytes)
}
