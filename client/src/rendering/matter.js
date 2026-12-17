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
  for (const r of region.records) {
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
    const debit = r.debits?.find(d => d.start <= offset && offset <= d.end)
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

