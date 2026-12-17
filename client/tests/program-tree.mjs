import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readTree, restoreTree, differences, listEntries } from '../src/api/programTree.js'

const hash = value => createHash('sha256').update(value).digest('hex')
function fixture() {
  const data = { 'main.py': 'main', 'lib/a.py': 'old' }
  const requests = []
  const api = {
    manifest: async () => ({
      version: 'v1', time: 42,
      files: { lib: null, ...Object.fromEntries(Object.entries(data).map(([key, value]) => [key, hash(value)])) },
    }),
    file: async (_, path) => {
      requests.push(path)
      return new Blob([data[path]])
    },
  }
  return { api, requests, data }
}

test('unchanged trees use only the manifest; same-size edits fetch one blob', async () => {
  const { api, requests, data } = fixture()
  const original = await readTree(api, 1)
  requests.length = 0
  await readTree(api, 1, original)
  assert.deepEqual(requests, [])
  data['lib/a.py'] = 'new'
  const next = await readTree(api, 1, original)
  assert.deepEqual(requests, ['lib/a.py'])
  assert.deepEqual((await differences(original, next)).map(d => d.path), ['lib/a.py'])
  assert.equal(listEntries(next, 'lib')[0].name, 'a.py')
})

test('one conditional upload includes only changed bytes, plus directory and deletion metadata', async () => {
  const { api } = fixture()
  const server = await readTree(api, 1)
  const files = new Map(server.files)
  files.delete('lib/a.py')
  files.set('empty', null)
  files.set('binary', new Blob([new Uint8Array([0, 10, 255])]))
  api.commit = async (_, body) => {
    const bytes = Buffer.from(await body.arrayBuffer())
    const i = bytes.indexOf(10)
    const plan = JSON.parse(bytes.subarray(0, i))
    assert.equal(plan.version, 'v1')
    assert.equal(plan.files.empty, null)
    assert.equal(plan.files['lib/a.py'], undefined)
    assert.deepEqual(plan.uploads, [['binary', 3]])
    assert.deepEqual([...bytes.subarray(i + 1)], [0, 10, 255])
    return { version: 'v2', time: 43 }
  }
  assert.equal((await restoreTree(api, 1, server, { files })).version, 'v2')
})

test('failed commit preserves both the previous tree and client draft', async () => {
  const { api } = fixture()
  const server = await readTree(api, 1)
  const files = new Map(server.files).set('main.py', new Blob(['draft']))
  api.commit = async () => { throw new Error('409') }
  await assert.rejects(restoreTree(api, 1, server, { files }), /409/)
  assert.equal(await server.files.get('main.py').text(), 'main')
  assert.equal(await files.get('main.py').text(), 'draft')
})
