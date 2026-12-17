export function collectRings(regions) {
  const rings = new Map()
  for (const region of [...regions].filter(Boolean).sort((a,b) => a.tick - b.tick)) {
    for (const r of region.records) {
      const { x, y } = r.center
      const added = Object.keys(r.added_mg).length > 0
      const key = [x, y, r.radius_px, added].join()
      rings.set(key, { x: x + .5, y: y + .5, size: 2 * r.radius_px + 1, added, alpha: 1 })
    }
    // Keep the continuous coordinates; rounding is only for inventory queries.
    for (const c of region.ejecta) {
      rings.set(c.id, { x: c.x, y: c.y, size: 2 * c.radius_px + 1, added: true, alpha: 1 })
    }
  }
  return rings
}

export function ringProgress(clock, now) {
  if (!clock) return 1
  const elapsed = clock.interval ? (now - clock.start) / clock.interval : 0
  return Math.min(1, Math.max(0, clock.progress + elapsed))
}

export function sampleRing({ from, to }, t) {
  const fade = t * t * (3 - 2 * t)
  const scale = from.alpha === to.alpha ? t : fade
  return {
    x: from.x + (to.x - from.x) * t,
    y: from.y + (to.y - from.y) * t,
    size: from.size + (to.size - from.size) * scale,
    alpha: from.alpha + (to.alpha - from.alpha) * fade,
    added: to.added,
  }
}

export function ringTracks(before, after, clock, previous = new Map()) {
  const tracks = new Map()
  for (const key of new Set([...before.keys(), ...after.keys()])) {
    const a = before.get(key), b = after.get(key)
    const from = a ?? { ...b, size: b.size * .2, alpha: 0 }
    const to = b ?? { ...a, size: a.size * 1.15, alpha: 0 }
    const same = r => r && r.x === to.x && r.y === to.y && r.size === to.size && r.alpha === to.alpha
    const old = previous.get(key)
    // Independent live regions refresh at different times; don't restart unchanged tracks.
    if (clock && old && (same(old.to) || (!b && !old.to.alpha))) tracks.set(key, old)
    else tracks.set(key, { from, to, clock: same(from) ? null : clock })
  }
  return tracks
}
