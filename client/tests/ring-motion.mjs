import assert from 'node:assert/strict'
import { collectRings, ringProgress, ringTracks, sampleRing } from '../src/rendering/ringMotion.js'

const clock = { start: 100, progress: 0, interval: 1000 }
const region = (x, radius_px) => ({ records: [], ejecta: [{ id: 'cloud', x, y: -1.25, radius_px }] })
const a = collectRings([region(.25, 1)])
const b = collectRings([region(10.25, 3)])
const tracks = ringTracks(a, b, clock)
const track = tracks.get('cloud')
assert.deepEqual(sampleRing(track, ringProgress(clock, 600)),
  { x: 5.25, y: -1.25, size: 5, added: true, alpha: 1 })
assert.equal(ringProgress({ ...clock, progress: .5, interval: 0 }, 3000), .5)
assert.equal(ringProgress({ ...clock, progress: .5, interval: 500 }, 350), 1)
assert.equal(ringTracks(a, b, clock, tracks).get('cloud'), track)
const empty = new Map()
const entering = ringTracks(empty, a, clock).get('cloud')
const leaving = ringTracks(a, empty, clock).get('cloud')
assert.equal(sampleRing(entering, 0).alpha, 0)
assert.equal(sampleRing(entering, .5).alpha, .5)
assert.equal(sampleRing(leaving, 1).alpha, 0)
assert.equal(ringTracks(a, a, clock).get('cloud').clock, null)
assert.equal(ringTracks(a, b, null).get('cloud').clock, null)
