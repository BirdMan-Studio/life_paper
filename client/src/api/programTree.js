// null is a directory. Keep immutable blobs so an external deletion can be undone.
const hashes = new WeakMap()
async function digest(blob) {
  if (blob === null) return null
  if (!hashes.has(blob)) {
    const bytes = await crypto.subtle.digest('SHA-256', await blob.arrayBuffer())
    hashes.set(blob, Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, '0')).join(''))
  }
  return hashes.get(blob)
}

export async function readTree(api, id, previous) {
  for (let attempt = 0; attempt < 2; ++attempt) {
    const { files: manifest, version, time } = await api.manifest(id)
    const files = new Map()
    let stale = false
    for (const [path, hash] of Object.entries(manifest)) {
      if (hash === null) { files.set(path, null); continue }
      let blob = previous?.files.get(path)
      if (!blob || await digest(blob) !== hash) {
        blob = await api.file(id, path)
        if (await digest(blob) !== hash) { stale = true; break }
      }
      files.set(path, blob)
    }
    if (!stale) return { files, version, time }
  }
  throw new Error('读取期间 AI 文件发生变化，请重试。')
}

export async function differences(server, client) {
  const changes = []
  for (const path of new Set([...server.files.keys(), ...client.files.keys()])) {
    const reason = !server.files.has(path) ? '仅客户端' : !client.files.has(path) ? '仅服务端' :
      await digest(server.files.get(path)) !== await digest(client.files.get(path)) ? '内容或类型不同' : ''
    if (reason) changes.push({ path, reason })
  }
  return changes
}

export async function restoreTree(api, id, server, client) {
  const files = Object.create(null)
  const uploads = [], parts = []
  for (const [path, blob] of client.files) {
    const hash = files[path] = await digest(blob)
    const old = server.files.get(path)
    if (blob && (!old || await digest(old) !== hash)) {
      uploads.push([path, blob.size])
      parts.push(blob)
    }
  }
  const header = JSON.stringify({ version: server.version, files, uploads })
  const body = new Blob([header, '\n', ...parts], { type: 'application/octet-stream' })
  const result = await api.commit(id, body)
  return { files: client.files, version: result.version, time: result.time }
}

export function listEntries(tree, folder) {
  const prefix = folder ? folder + '/' : ''
  const entries = []
  for (const [path, blob] of tree.files) {
    if (!path.startsWith(prefix)) continue
    const name = path.slice(prefix.length)
    if (!name.includes('/')) entries.push({ path, name, kind: blob ? 'file' : 'folder', size: blob?.size })
  }
  return entries
}
