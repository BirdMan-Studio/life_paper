// Four-neighbor connected components, measured in world pixels.
export function measureRegions(keys, resolution, size) {
  const seen = new Uint8Array(keys.length)
  const regions = []
  for (let start = 0; start < keys.length; start++) {
    if (seen[start]) continue
    const queue = [start]
    seen[start] = 1
    let minX = resolution, minY = resolution, maxX = 0, maxY = 0
    for (let cursor = 0; cursor < queue.length; cursor++) {
      const index = queue[cursor], x = index % resolution, y = Math.floor(index / resolution)
      minX = Math.min(minX, x); maxX = Math.max(maxX, x)
      minY = Math.min(minY, y); maxY = Math.max(maxY, y)
      for (const next of [x ? index - 1 : -1, x + 1 < resolution ? index + 1 : -1, y ? index - resolution : -1, y + 1 < resolution ? index + resolution : -1]) {
        if (next < 0 || seen[next] || keys[next] !== keys[start]) continue
        seen[next] = 1
        queue.push(next)
      }
    }
    const unit = size / resolution
    regions.push({ terrain: keys[start], width_px: (maxX - minX + 1) * unit,
      height_px: (maxY - minY + 1) * unit, area_px2: queue.length * unit ** 2,
      touches_map_edge: minX === 0 || minY === 0 || maxX === resolution - 1 || maxY === resolution - 1 })
  }
  return regions.sort((a, b) => b.area_px2 - a.area_px2)
}
