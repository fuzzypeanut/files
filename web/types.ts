export type Context = {
  organization: string
  user?: {actorId: string}
  route?: string
  location?: string
  signal: AbortSignal
  navigate?: (path: string) => boolean
  request<T>(path: string, options?: RequestInit): Promise<T>
  subscribeOptionalCapabilities?: (listener: (bindings: Readonly<Record<string, string>>) => void) => () => void
}

export type Kind = 'folder' | 'file' | 'link'
export type Node = {
  id: string; parent: string | null; kind: Kind; name: string; revision: number; size: number; contentType: string
  createdAt: string; updatedAt: string; trashedAt: string | null; favorite: boolean; preview: 'image' | 'text' | 'pdf' | 'audio' | 'video' | null
  access: Access; shared: boolean
  /** In an external folder (PRD 0048): stored on operator-approved external storage, with no trash. */
  external?: boolean
  target?: {provider: string; organization: string; id: string; revision: number | null} | null
  source?: {provider: string; label: string} | null
  location?: string; checksum?: string | null; path?: Crumb[]; inShared?: boolean
}
export type Access = 'owner' | 'editor' | 'viewer'
export type Crumb = {id: string; name: string}
export type Folder = {id: string | null; name: string; path: Crumb[]; access?: Access; shared?: boolean}
export type Page = {items: Node[]; nextCursor: string | null; folder?: Folder; retentionDays?: number}
export type Usage = {used: number; reserved: number; quota: number}
export type MemberQuota = {member: string; used: number; reserved: number; quota: number; override: number | null}
export type QuotaPage = {defaultQuota: number; items: MemberQuota[]; nextCursor: string | null}
export type View = 'files' | 'shared' | 'office' | 'recent' | 'favorites' | 'trash' | 'search'
export type Sort = 'name' | 'modified' | 'size'
export type Task = {
  key: string; file: File; parent: string; parentName: string; name: string; size: number; sent: number; replace?: string
  status: 'queued' | 'uploading' | 'done' | 'failed' | 'cancelled'; error?: string; uploadId?: string; controller?: AbortController
}
export type Revision = {number: number; size: number; contentType: string; createdAt: string; byMe: boolean; current: boolean}
type ShareLabel = {displayName?: string; disambiguator?: string}
export type Shares = {people: (ShareLabel & {actorId: string; role: 'viewer' | 'editor'})[]; groups: (ShareLabel & {groupId: string; role: 'viewer' | 'editor'})[]}
export type Retention = {trashDays: number; keepRevisions: number; revisionDays: number | null}
export type ExternalFolder = {
  id: string; name: string; destination: string; available: boolean; quota: number; used: number; reserved: number; createdAt: string
  people: {actorId: string; role: 'viewer' | 'editor'}[]; groups: {groupId: string; role: 'viewer' | 'editor'}[]
}
export type ExternalPage = {destinations: {id: string; name: string}[]; folders: ExternalFolder[]}
