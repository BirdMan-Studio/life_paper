import assert from 'node:assert/strict'
import { matterAt, mergeRegion } from '../src/rendering/matter.js'

const tile = { x: -1, y: 2, key: 'grassland', nutrients: 50 }
const record = {
  sequence: 1, tick: 0, center: { x: -1, y: 2 }, radius_px: 1, cell_count: 5,
  expires_at_tick: 10000, added_mg: {},
  debits: [{ start: 4, end: 4, natural: { cellulose: .6 } }],
}
const data = {
  tick: 5000, retention_per_tick: .999, withdrawal_recovery_ticks: 10000,
  records: [record], ejecta: [{ x: -.2, y: 2, radius_px: .9, amounts_mg: { water: 5 } }],
}
const first = mergeRegion(null, data)
const stock = (point, region) => Object.fromEntries(matterAt(point, region))
assert.deepEqual(stock(tile, first), { monosaccharide: .1, polysaccharide: .3, cellulose: .3, water: 1 })
assert.equal(stock({ ...tile, x: 0 }, first).cellulose, .6)
assert.deepEqual(stock({ ...tile, key: 'pond' }, first), { water: 1 })
const next = mergeRegion(first, { ...data, records: [], ejecta: [] })
assert.equal(stock(tile, next).water, undefined)
assert.equal(stock(tile, next).cellulose, .3)
const expired = mergeRegion(next, { ...data, tick: 10000, records: [], ejecta: [] })
assert.equal(expired.records.length, 0)
assert.equal(stock(tile, expired).cellulose, .6)
const deposited = mergeRegion(null, { ...data, tick: 1, ejecta: [], records: [
  { ...record, added_mg: { water: 10 }, debits: [] },
  { ...record, sequence: 2, debits: [{ start: 4, end: 4, natural: {}, deposits: [[10000, { water: 1 }]] }] },
] })
assert.equal(stock(tile, deposited).water, .999)

import { restoreMatter, replayMatter } from '../src/rendering/replayMatter.js'
const frames = Array.from({ length: 60 }, (_, i) => ({
  tick: 101 + i,
  matter_base: i ? null : [{ ...record, original_sequence: 1 }],
  matter: {
    after: i < 2 ? 1 : 2, cursor: i ? 2 : 1,
    events: i === 1 ? [{ ...record, original_sequence: 2, debits: [] }] : [],
    ejecta: i === 59 ? data.ejecta : [],
  },
}))
const seek = await restoreMatter(frames[59], null, 1, (from, count) => {
  assert.ok(count <= 24)
  return frames.slice(from - 101, from - 101 + count)
})
assert.equal(seek.complete, true)
assert.deepEqual(seek.records.map(r => r.sequence), [1, 2])
assert.deepEqual(seek, frames.reduce((prev, frame) => replayMatter(frame, prev), null))
assert.equal(stock(tile, seek).water, 1)
assert.equal(replayMatter(frames[0], seek).records.length, 1)
assert.equal(replayMatter({ missing: true }, seek), null)
assert.equal(replayMatter(frames[5], null).complete, false)

import { supplementMatter } from '../src/rendering/replayMatter.js'
const sparse = replayMatter({ tick: 5000, matter: { after: 1, cursor: 2, events: [
  { ...record, tick: 5000, original_sequence: 2, debits: [], added_mg: { water: 5 } },
] } }, null)
assert.equal(stock(tile, sparse).water, 1)
const filled = await supplementMatter(sparse, async () => ({ records: [
  record, { ...sparse.records[0] },
] }))
assert.equal(filled.complete, true)
assert.equal(stock(tile, filled).cellulose, .3)
assert.equal(stock(tile, filled).water, 1)
const old = replayMatter({ tick: 5000 }, null)
assert.equal(stock(tile, old).cellulose, .6)
const estimated = await supplementMatter(old, async () => ({ records: [
  record, { ...record, sequence: 2, tick: 5001 },
] }))
assert.equal(estimated.complete, false)
assert.equal(stock(tile, estimated).cellulose, .3)

// The first retained frame is mid-segment. Only the next baseline still has the debit.
const trimmed = replayMatter({ tick: 5042, matter: { after: 3, cursor: 3, events: [], ejecta: [] } }, null)
const recovered = await supplementMatter(trimmed, async () => ({ records: [] }), async tick => {
  assert.equal(tick, 5101)
  return { tick, matter: { ejecta: data.ejecta }, matter_base: [
    { ...record, original_sequence: 1 },
    { ...record, original_sequence: 2, tick: 5043 },
    { ...record, original_sequence: 4, tick: 5042 },
  ] }
})
assert.equal(recovered.complete, false)
assert.deepEqual(recovered.records.map(r => r.sequence), [1])
assert.deepEqual(recovered.ejecta, [])
assert.ok(stock(tile, recovered).cellulose < .6)
const advanced = replayMatter({ tick: 5043, matter: { after: 3, cursor: 3, events: [] } }, recovered)
assert.deepEqual(advanced.records, recovered.records)

const long = { ...trimmed, cursor: 1201 }
let pages = 0
const full = await supplementMatter(long, async (after, limit) => {
  pages++
  return { has_more: after + limit < long.cursor, records: Array.from({ length: limit }, (_, i) => ({
    ...record, sequence: after + i + 1, expires_at_tick: after + i === 1200 ? 10000 : 10,
  })) }
})
assert.equal(pages, 7)
assert.equal(full.complete, true)
assert.deepEqual(full.records.map(r => r.sequence), [1201])

import { createHistoryCache } from '../src/rendering/replayMatter.js'
const cache = createHistoryCache(1)
let requests = 0, state
async function playOld(tick) {
  state = await supplementMatter(replayMatter({ tick }, state), async (after, limit) => {
    requests++
    const count = Math.min(limit, 1801 - after)
    return { tick: 2200, has_more: after + count < 1801,
      records: Array.from({ length: count }, (_, i) => ({
        ...record, sequence: after + i + 1, tick: after + i + 1,
      })) }
  }, null, cache)
  assert.equal(state.records.length, Math.min(1801, tick))
  assert.ok(state.records.every(row => row.tick <= tick))
}
for (const tick of [2000, 2001, 2002, 100, 101, 1800, 1801, 2100]) {
  await playOld(tick)
  assert.equal(requests, 10)
}

// A tick split across pages must be read to the end, even after a seek.
const splitCache = createHistoryCache(1)
let reads = 0
const readSplit = async (after, limit) => {
  reads++
  return { tick: 100, has_more: !after, records: Array.from({ length: after ? 1 : limit },
    (_, i) => ({ ...record, tick: 50, sequence: after + i + 1 })) }
}
const beforeSplit = await supplementMatter(replayMatter({ tick: 49 }, null), readSplit, null, splitCache)
assert.equal(beforeSplit.records.length, 0)
assert.equal(reads, 1)
const atSplit = await supplementMatter(replayMatter({ tick: 50 }, beforeSplit), readSplit, null, splitCache)
assert.equal(atSplit.records.length, 201)
assert.equal(reads, 2)
