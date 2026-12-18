import { mergeRegion } from './matter.js'

// Segment baselines already include the events of their own tick.
export function replayMatter(frame, previous) {
  if (frame.missing) return null
  const m = frame.matter ?? {}
  const base = frame.matter_base ?? m.records
  const contiguous = previous != null && previous.tick === frame.tick - 1 && (m.after == null || previous.cursor === m.after)
  const records = (base ?? m.events ?? []).map((r, i) => ({
    ...r, sequence: r.original_sequence || r.sequence || (m.after ?? previous?.cursor ?? 0) + i + 1,
  }))
  return mergeRegion(contiguous ? previous : null, {
    tick: frame.tick, cursor: m.cursor ?? (contiguous ? previous.cursor : undefined), ejecta: m.ejecta ?? [], records,
    historyIndex: contiguous && !base ? previous.historyIndex : 0,
    reset: !!base, complete: !!base || m.after === 0 || (contiguous && !!frame.matter && previous.complete),
    // Frames carry their own stock rules. V3 frames before stamp_v1 used fixed defaults.
    retention_per_tick: m.retention_per_tick ?? .999,
    withdrawal_recovery_ticks: m.withdrawal_recovery_ticks ?? 10000,
    restored_epsilon_mg: m.restored_epsilon_mg ?? .000001,
  })
}

export async function restoreMatter(frame, previous, first, read) {
  const current = replayMatter(frame, previous)
  if (!current || current.complete || !frame.matter?.events || (previous?.tick === frame.tick - 1 && previous.cursor === frame.matter.after)) return current
  // A random seek needs at most one 100-tick segment. Read backwards until a baseline.
  const start = Math.max(first, Math.floor((frame.tick - 1) / 100) * 100 + 1)
  let end = frame.tick
  const history = []
  while (end > start) {
    const from = Math.max(start, end - 24)
    const rows = await read(from, end - from)
    if (!rows || rows.length !== end - from || rows[0].tick !== from) break
    history.unshift(...rows.map(({ tick, matter, matter_base, missing }) => ({ tick, matter, matter_base, missing })))
    if (rows.some(row => row.matter_base || row.missing || row.matter?.after === 0)) break
    end = from
  }
  // Immutable events allow one merge for the target tick instead of copying and
  // sorting thousands of active stamps for every intermediate frame. Only do
  // this for a verified continuous chain; a gap must never import future stock.
  const chain = [...history, frame]
  let baseIndex = chain.length - 1
  while (baseIndex >= 0) {
    const row = chain[baseIndex]
    const base = row.matter_base ?? row.matter?.records
    if (row.missing || !row.matter) break
    if (base || row.matter.after === 0) {
      const active = (base ?? row.matter.events ?? []).slice()
      for (let i = baseIndex + 1; i < chain.length; i++)
        for (const event of chain[i].matter.events) active.push(event)
      if (active.every(event => event.original_sequence || event.sequence)) {
        const result = replayMatter({ ...frame, matter_base: active }, null)
        // The target is a delta, not itself a new segment boundary.
        return { ...result, reset: false }
      }
      break
    }
    const prior = chain[baseIndex - 1]
    if (!Array.isArray(row.matter.events) || !prior?.matter ||
        prior.tick + 1 !== row.tick || prior.matter.cursor !== row.matter.after) break
    baseIndex--
  }
  return replayMatter(frame, history.reduce((state, row) => replayMatter(row, state), null))
}

// One append-only ledger per replay session. Keep only operations that can
// affect a playable tick; the sequence watermark also counts expired events.
export function createHistoryCache(first = 0) {
  return { first, rows: [], after: 0, through: -1, firstGap: Infinity }
}

export async function supplementMatter(snapshot, readHistory, readCheckpoint, cache = createHistoryCache()) {
  if (!snapshot || snapshot.complete) return snapshot
  const known = Number.isSafeInteger(snapshot.cursor)
  const end = known ? snapshot.cursor : Infinity
  const records = new Map()
  function include(row) {
    const sequence = row.original_sequence || row.sequence
    if (sequence > 0 && sequence <= end && row.tick <= snapshot.tick && row.expires_at_tick > snapshot.tick)
      records.set(sequence, { ...row, sequence })
  }
  while (cache.after < end && cache.through < snapshot.tick) {
    const start = cache.after
    let data
    try {
      data = await readHistory(start, Math.min(200, end - start))
    } catch (error) {
      if (error.name === 'AbortError') throw error
      break
    }
    if (!Array.isArray(data?.records)) break
    for (const row of data.records) {
      if (row.sequence <= cache.after) continue
      if (row.sequence > cache.after + 1) cache.firstGap = Math.min(cache.firstGap, cache.after + 1)
      cache.after = row.sequence
      // A page boundary may split a tick; only preceding ticks are complete.
      cache.through = Math.max(cache.through, row.tick - 1)
      if (row.expires_at_tick > cache.first) cache.rows.push(row)
    }
    if (!data.has_more) {
      cache.through = Math.max(cache.through, data.tick ?? snapshot.tick)
      break
    }
    if (cache.after === start) break
  }
  // A contiguous frame already inherited all earlier active operations.
  // A seek starts at index zero, reusing the same ledger without network reads.
  let historyIndex = snapshot.historyIndex ?? 0
  while (historyIndex < cache.rows.length) {
    const row = cache.rows[historyIndex]
    if (row.tick > snapshot.tick || row.sequence > end) break
    include(row)
    historyIndex++
  }
  const complete = known && cache.after >= end && cache.firstGap > end
  // Retention can trim the start of a segment. Static operations are immutable:
  // borrow surviving earlier operations only, never the later moving clouds.
  if (!complete && readCheckpoint) {
    const next = Math.ceil(snapshot.tick / 100) * 100 + 1
    try {
      const frame = await readCheckpoint(next)
      for (const row of frame?.matter_base ?? frame?.matter?.records ?? []) include(row)
    } catch (error) {
      if (error.name === 'AbortError') throw error
      // Older servers may have no checkpoint. Keep the available ledger.
    }
  }
  return mergeRegion(null, {
    ...snapshot, reset: true, complete, historyIndex,
    records: [...records.values(), ...snapshot.records],
  })
}
