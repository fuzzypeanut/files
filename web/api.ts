import type {Context, Node, Task} from './types'

/** Matches the service: below the Gateway's 4 MiB request limit. */
export const CHUNK = 4 * 1024 * 1024 - 64 * 1024
/** Above this size, save directly to disk where the browser supports it. */
const STREAM_TO_DISK = 256 * 1024 * 1024

export type Failure = {status?: number; code?: string}
export function failure(error: unknown): Failure {
  return error && typeof error === 'object' ? error as Failure : {}
}

const messages: Record<string, string> = {
  OPERATION_OUTCOME_UNKNOWN: 'Files could not confirm the result. Refresh to check whether the change was saved before starting it again.',
  OPERATION_DENIED: 'You no longer have access to perform this operation.',
  NAME_TAKEN: 'An item with this name already exists here.',
  TOO_DEEP: 'Folders can be at most 250 levels deep.',
  INVALID_NAME: 'Names cannot be empty, contain / or \\, contain invisible characters that change the direction of text, or be . or ..',
  INVALID_MOVE: 'A folder cannot be moved or copied into itself.',
  STALE_REVISION: 'This item changed in another window. Refresh and try again.',
  QUOTA_EXCEEDED: 'There is not enough storage space left.',
  TOO_LARGE: 'This file is larger than Files allows.',
  TOO_MANY_UPLOADS: 'Finish or cancel some uploads first.',
  CHECKSUM_MISMATCH: 'The file changed or was damaged while uploading. Try again.',
  STORAGE_UNAVAILABLE: 'File storage is temporarily unavailable. Try again shortly.',
  CONTENT_CORRUPT: 'This file failed its integrity check and cannot be opened.',
  COPY_TOO_LARGE: 'Copy at most 2,000 items at a time.',
  NOT_IN_TRASH: 'Move items to the trash before deleting them permanently.',
  NOT_FOUND: 'This item is no longer available.',
  PERMISSION_DENIED: 'You do not have permission to change this item.',
  OWNER_ONLY: 'Only the owner can do this.',
  CROSS_OWNER_MOVE: 'Items can only be moved within one person’s files. Make a copy instead.',
  GROUP_NOT_ADMITTED: 'This group cannot be used for sharing.',
  GROUP_SHARING_UNAVAILABLE: 'Group sharing is temporarily unavailable.',
  TOO_MANY_GRANTS: 'This item has reached its sharing limit.',
  ARCHIVE_TOO_LARGE: 'Folder downloads are limited to 10,000 items, 2 GB and 4 MB of names. Download smaller folders.',
  TOO_MANY_ARCHIVES: 'Wait for your other folder downloads to finish.',
  ACCESS_DENIED: 'You no longer have access to Files.',
  FILES_UNAVAILABLE: 'Files is temporarily unavailable.',
  NO_TRASH: 'External storage has no trash. Delete the item permanently instead.',
  UNKNOWN_DESTINATION: 'The operator has not approved this storage destination.',
  // From the application that renders the copy. The text covers the reasons of each application in Office.
  EXPORT_UNSUPPORTED: 'This item has content that a copy cannot keep. In a presentation, replace or delete pictures and backgrounds without an image. In a spreadsheet, discussions cannot be copied: open it, choose File > Make a copy, and save that copy instead. You can also download the file in its application.',
  TOO_MANY_FOLDERS: 'This organization has reached its external folder limit.',
}

export function explain(error: unknown, fallback = 'Something went wrong. Try again.'): string {
  const {code, status} = failure(error)
  if (code && messages[code]) return messages[code]
  if (status === 413) return messages.TOO_LARGE
  if (error instanceof DOMException && error.name === 'AbortError') return 'Cancelled.'
  return fallback
}

export class Api {
  constructor(readonly context: Context) {}
  get<T>(path: string, params?: Record<string, string | number | undefined | null>, signal?: AbortSignal): Promise<T> {
    const query = new URLSearchParams()
    for (const [key, value] of Object.entries(params ?? {})) if (value !== undefined && value !== null && value !== '') query.set(key, String(value))
    return this.context.request<T>(query.size ? `${path}?${query}` : path, {signal})
  }
  send<T>(method: string, path: string, body?: unknown, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> {
    return this.context.request<T>(path, {method, headers, signal, body: body === undefined ? undefined : JSON.stringify(body)})
  }
  /** A raw chunk upload. The Shell helper labels bodies as JSON; the service reads the raw bytes. */
  chunk<T>(path: string, data: ArrayBuffer, signal?: AbortSignal): Promise<T> {
    return this.context.request<T>(path, {method: 'PUT', body: data, signal})
  }
}

export async function sha256(data: ArrayBuffer): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', data))
  return Array.from(digest, byte => byte.toString(16).padStart(2, '0')).join('')
}

function bytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64)
  const out = new Uint8Array(new ArrayBuffer(binary.length))
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i)
  return out
}

/** Upload or resume one file in verified chunks. Progress is reported after each stored chunk. */
export async function upload(api: Api, task: Task, progress: () => void): Promise<Node> {
  const signal = task.controller!.signal
  if (task.uploadId) {
    const status = await api.get<{received: number; completed?: Node}>('/upload', {id: task.uploadId}, signal)
    if (status.completed) return status.completed
    task.sent = status.received
  } else {
    const begun = await api.send<{id: string; received: number}>('POST', '/uploads',
      {parent: task.parent, name: task.name, size: task.size, ...(task.replace ? {replace: task.replace} : {})})
    if (signal.aborted) {
      // Cancelled before the service named the upload, so only this call can discard it. If that fails, the upload expires.
      await api.send('DELETE', `/upload?id=${begun.id}`).catch(() => {})
      signal.throwIfAborted()
    }
    task.uploadId = begun.id
    task.sent = begun.received
  }
  progress()
  while (task.sent < task.size) {
    signal.throwIfAborted()
    const data = await task.file.slice(task.sent, task.sent + CHUNK).arrayBuffer()
    const digest = await sha256(data)
    const stored = await api.chunk<{received: number}>(`/upload?id=${task.uploadId}&offset=${task.sent}&sha256=${digest}`, data, signal)
    task.sent = stored.received
    progress()
  }
  signal.throwIfAborted()
  task.completing = true
  progress()
  return api.send<Node>('POST', `/upload/complete?id=${task.uploadId}`)
}

/** What to download: a file (optionally one revision) or a prepared folder archive. */
export type Source = {name: string; size: number; path: '/content/chunk' | '/archive/chunk'; params: Record<string, string | number>}
export const fileSource = (node: Node, revision?: number): Source =>
  ({name: node.name, size: node.size, path: '/content/chunk', params: revision ? {id: node.id, revision} : {id: node.id}})

/** All chunks as bytes (bounded by the caller for previews). */
export async function content(api: Api, node: Node | Source, signal?: AbortSignal, limit = Infinity, progress?: (done: number) => void): Promise<Uint8Array<ArrayBuffer>[]> {
  const source = 'params' in node ? node : fileSource(node)
  const parts: Uint8Array<ArrayBuffer>[] = []
  const chunks = Math.ceil(source.size / CHUNK)
  for (let seq = 0; seq < chunks && seq * CHUNK < limit; seq++) {
    const part = await api.get<{data: string}>(source.path, {...source.params, seq}, signal)
    parts.push(bytes(part.data))
    progress?.(Math.min(source.size, (seq + 1) * CHUNK))
  }
  return parts
}

type SaveHandle = {createWritable(): Promise<{write(data: Uint8Array<ArrayBuffer>): Promise<void>; close(): Promise<void>; abort(): Promise<void>}>}
type Picker = (options: {suggestedName: string}) => Promise<SaveHandle>

/** Save a file. Large files stream to disk where supported; otherwise the browser assembles a download. */
export async function save(api: Api, node: Node | Source, signal?: AbortSignal, progress?: (done: number) => void): Promise<void> {
  const source = 'params' in node ? node : fileSource(node)
  const picker = (window as unknown as {showSaveFilePicker?: Picker}).showSaveFilePicker
  if (picker && source.size > STREAM_TO_DISK) {
    const writable = await (await picker({suggestedName: source.name})).createWritable()
    try {
      const chunks = Math.ceil(source.size / CHUNK)
      for (let seq = 0; seq < chunks; seq++) {
        const part = await api.get<{data: string}>(source.path, {...source.params, seq}, signal)
        await writable.write(bytes(part.data))
        progress?.(Math.min(source.size, (seq + 1) * CHUNK))
      }
      await writable.close()
    } catch (error) {
      await writable.abort().catch(() => {})
      throw error
    }
    return
  }
  const parts = await content(api, source, signal, Infinity, progress)
  const url = URL.createObjectURL(new Blob(parts, {type: 'application/octet-stream'}))
  const link = document.createElement('a')
  link.href = url
  link.download = source.name
  document.body.append(link)
  link.click()
  link.remove()
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

const units = ['B', 'KB', 'MB', 'GB', 'TB']
export function size(value: number): string {
  let index = 0
  let amount = value
  while (amount >= 1024 && index < units.length - 1) { amount /= 1024; index++ }
  return index === 0 ? `${amount} B` : `${amount.toFixed(amount < 10 ? 1 : 0)} ${units[index]}`
}

const dates = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium', timeStyle: 'short'})
const days = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium'})
export function when(value: string, short = false): string { return (short ? days : dates).format(new Date(value)) }

export function typeLabel(node: Node): string {
  if (node.kind === 'folder') return 'Folder'
  const known: Record<string, string> = {
    'image/png': 'PNG image', 'image/jpeg': 'JPEG image', 'image/gif': 'GIF image', 'image/webp': 'WebP image', 'image/bmp': 'BMP image',
    'text/plain': 'Text', 'text/markdown': 'Markdown', 'text/csv': 'CSV', 'text/html': 'HTML (shown as text)', 'application/json': 'JSON',
    'application/pdf': 'PDF', 'application/zip': 'ZIP archive', 'application/octet-stream': 'Binary file',
  }
  return known[node.contentType] ?? node.contentType ?? 'File'
}
