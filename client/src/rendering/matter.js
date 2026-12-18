function add(dest, amounts, scale = 1) {
  for (const [id, mg] of Object.entries(amounts)) dest[id] = (dest[id] || 0) + mg * scale
}

function cellCount(radius) {
  let count = 0
  for (let y = -radius; y <= radius; y++)
    count += 2 * Math.floor(Math.sqrt(radius ** 2 - y ** 2)) + 1
  return count
}

export function mergeRegion(previous, data) {
  const records = new Map(data.reset ? [] : previous?.records.map(r => [r.sequence, r]))
  for (const r of data.records) records.set(r.sequence, r)
  return { ...data, records: [...records.values()].filter(r => r.expires_at_tick > data.tick)
    .sort((a, b) => a.sequence - b.sequence) }
}

// Live and replay snapshots both use immutable arrays, including after seeking.
// Build the local directory only if the user actually queries a cell.
const bySnapshot = new WeakMap()
const tile = value => Math.floor(value / 16)
function candidates(records, x, y) {
  if (records.length < 32) return records
  let buckets = bySnapshot.get(records)
  if (!buckets) {
    buckets = new Map()
    for (const r of records) {
      const { center, radius_px: radius } = r
      if (!Number.isInteger(radius) || radius < 0 || radius > 64 || !Number.isSafeInteger(center.x) || !Number.isSafeInteger(center.y)) return records
      for (let i = tile(center.x - radius); i <= tile(center.x + radius); i++)
        for (let j = tile(center.y - radius); j <= tile(center.y + radius); j++) {
          const key = i + ':' + j
          if (!buckets.has(key)) buckets.set(key, [])
          buckets.get(key).push(r)
        }
    }
    bySnapshot.set(records, buckets)
  }
  return buckets.get(tile(x) + ':' + tile(y)) ?? []
}

function debitAt(debits, x, y, offset) {
  if (!debits) return
  if (Array.isArray(debits)) return debits.find(d => d.start <= offset && offset <= d.end)
  const { stamp_v1: shape, values } = debits
  if (!shape || !Array.isArray(values)) throw new Error('Unsupported matter stamp')
  if (shape.disk != null) return values[shape.disk]
  if (shape.geometry) {
    const { cuts, runs } = shape.geometry
    let group = 0
    for (const [i, { p, r }] of cuts.entries()) {
      if ((x - p.x) ** 2 + (y - p.y) ** 2 <= r ** 2) group |= 1 << i
    }
    return runs[group] == null ? undefined : values[runs[group]]
  }
  // Byte arrays rather than u64 JSON numbers: exact even beyond JS's 53-bit limit.
  for (const m of shape.cropped) {
    const col = x - m.origin.x, row = y - m.origin.y
    if (col < 0 || col >= m.width || row < 0 || row >= m.height) continue
    const bit = row * m.width + col
    if (m.bits[bit >> 3] & (1 << (bit & 7))) return values[m.run]
  }
}

// Mirror WorldMatter::stock. Deposits with different expiry ticks are separate batches.
export function matterAt({ x, y, key, nutrients }, region) {
  const capacity = key !== 'grassland' ? 0 : nutrients <= 20 ? .4 : nutrients <= 80 ? 1 : 2
  const base = { monosaccharide: capacity * .1, polysaccharide: capacity * .3, cellulose: capacity * .6 }
  const natural = { ...base }, batches = new Map()
  const { tick, retention_per_tick: retention, withdrawal_recovery_ticks: recovery } = region
  function batch(end) {
    if (!batches.has(end)) batches.set(end, {})
    return batches.get(end)
  }
  let last = 0, legacyEnd = 0
  function relax(time) {
    const dt = time - last
    for (const id in natural) {
      const cap = base[id] || 0
      const excess = (natural[id] - cap) * retention ** dt
      natural[id] = natural[id] < cap ? Math.min(cap, natural[id] + cap * dt / recovery)
        : cap + (dt && excess <= region.restored_epsilon_mg ? 0 : excess)
    }
    last = time
  }
  function finishLegacy() {
    if (!legacyEnd) return
    relax(tick)
    for (const id in natural) {
      const cap = base[id] || 0
      if (natural[id] > cap) {
        batch(legacyEnd)[id] = natural[id] - cap
        natural[id] = cap
      }
    }
    legacyEnd = 0
  }
  for (const r of candidates(region.records, x, y)) {
    const dx = x - r.center.x, dy = y - r.center.y, radius = r.radius_px
    if (dx ** 2 + dy ** 2 > radius ** 2) continue
    if (r.removed_fraction != null) {
      relax(r.tick)
      for (const id in natural) natural[id] *= 1 - r.removed_fraction
      add(natural, r.added_mg, 1 / r.cell_count)
      legacyEnd = Math.max(legacyEnd, r.expires_at_tick)
      continue
    }
    finishLegacy()
    const age = tick - r.tick, decay = retention ** age
    add(batch(r.expires_at_tick), r.added_mg, decay / r.cell_count)
    const offset = (dy + radius) * (2 * radius + 1) + dx + radius
    const debit = debitAt(r.debits, x, y, offset)
    if (!debit) continue
    add(natural, debit.natural, -Math.max(0, 1 - age / recovery))
    for (const [end, amounts] of debit.deposits || [])
      if (end > tick) add(batch(end), amounts, -decay)
  }
  finishLegacy()
  const total = {}
  for (const amounts of [natural, ...batches.values()])
    for (const [id, mg] of Object.entries(amounts))
      if (mg > 0) total[id] = (total[id] || 0) + mg
  for (const cloud of region.ejecta) {
    const radius = Math.ceil(cloud.radius_px)
    if ((x - Math.floor(cloud.x)) ** 2 + (y - Math.floor(cloud.y)) ** 2 <= radius ** 2)
      add(total, cloud.amounts_mg, 1 / cellCount(radius))
  }
  return Object.entries(total).filter(([, mg]) => mg > 0).sort((a, b) => b[1] - a[1])
}
