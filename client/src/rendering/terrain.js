export const terrainKeys = ['cliff', 'pond', 'valley', 'swamp', 'grassland', 'wetland', 'wall']
export const octaveLimits = { frequency: [0.25, 4], amplitude: [0, 2], maxCount: 8 }
export const noiseShapes = ['smooth', 'valleys', 'ridges', 'slope', 'directional_slope']
export const slopeSettings = { step: 1 / 32, magnitudeRange: 3, directionalRange: 2.5 }

export function noiseOctaves(settings) {
  const limit = (value, min, max) => Math.min(max, Math.max(min, value))
  return {
    frequency: limit(settings?.frequency_multiplier ?? 1, ...octaveLimits.frequency),
    amplitude: limit(settings?.amplitude_multiplier ?? 1, ...octaveLimits.amplitude),
    count: limit(Math.trunc(settings?.octaves ?? 1), 1, octaveLimits.maxCount),
  }
}
export const biomeThresholds = {
  lowHeight: 30, wallHeight: 95, dryMoisture: 60, pondMin: 81,
  lowSwampMax: 70, lowPondMax: 98,
  oldValleyMoisture: 70, oldSwampMoisture: 90,
}

export function pondMoistureMax(config) {
  if (config?.biome_rules === 'height_moisture_water_bands_v4') return 100
  if (config?.biome_rules === 'height_moisture_water_bands_v2') return 98
  if (config?.biome_rules === 'height_moisture_water_bands') return 94
  return 0
}

export const usesSplitWaterBands = config => config?.biome_rules === 'height_moisture_water_bands_v3'

export function classifyTerrain(config, h, m) {
  const t = biomeThresholds
  if (usesSplitWaterBands(config)) {
    if (h > t.wallHeight) return 'wall'
    if (h <= t.lowHeight) {
      if (m >= t.pondMin && m <= t.lowPondMax) return 'pond'
      if (m > t.dryMoisture && m <= t.lowSwampMax) return 'swamp'
      return 'valley'
    }
    return m >= t.pondMin ? 'pond' : m <= t.dryMoisture ? 'grassland' : 'wetland'
  }
  const pondMax = pondMoistureMax(config)
  if (pondMax) {
    if (h > t.wallHeight) return 'wall'
    if (m >= t.pondMin && m <= pondMax) return 'pond'
    if (h <= t.lowHeight) return m <= t.dryMoisture ? 'valley' : 'swamp'
    return m <= t.dryMoisture ? 'grassland' : 'wetland'
  }
  if (config.biome_rules === 'height_moisture') {
    if (h <= t.lowHeight) return m <= t.oldValleyMoisture ? 'valley' : m <= t.oldSwampMoisture ? 'swamp' : 'pond'
    if (h <= t.wallHeight) return m <= t.dryMoisture ? 'grassland' : 'wetland'
    return 'wall'
  }
  if (config.elevation_biomes) {
    return h <= 4 ? m >= 45 ? 'pond' : 'valley' : h <= 12 ? m >= 68 ? 'swamp' : 'valley' : h >= 85 ? m >= 70 ? 'wall' : 'cliff' : m >= 75 ? 'wetland' : 'grassland'
  }
  return h <= 10 ? m <= 90 ? 'cliff' : 'pond' : h <= 30 ? m <= 70 ? 'valley' : m <= 90 ? 'swamp' : 'pond' : h <= 95 ? m <= 70 ? 'grassland' : 'wetland' : 'wall'
}

const prefixedBiomes = new Set(['valley', 'swamp', 'pond', 'grassland', 'wetland'])
export function terrainTileName(tile, name = tile.key) {
  if (!prefixedBiomes.has(tile.key)) return name
  const band = value => value <= 20 ? 0 : value <= 80 ? 1 : 2
  const thermal = ['寒冷', '温暖', '炎热'][band(tile.temperature)]
  const nutrition = ['贫营养', '中营养', '富营养'][band(tile.nutrients)]
  return `${thermal} · ${nutrition} · ${name}`
}

export function contains(area, x, y) {
  if (!area) return true
  if (area.shape === 'circle') return (x - area.center.x) ** 2 + (y - area.center.y) ** 2 <= area.radius_px ** 2
  const dx = x - area.origin.x, dy = y - area.origin.y
  const inside = dx >= 0 && dy >= 0 && dx < area.size_x_px && dy < area.size_y_px
  if (area.shape === 'rectangle') return inside
  return inside && Math.min(dx, dy, area.size_x_px - 1 - dx, area.size_y_px - 1 - dy) < area.thickness_px
}

// noise-rs 0.9: XOR permutation hashing, diagonal gradients, quintic interpolation.
function unclampedPerlin(x, y, table) {
  const ix = Math.floor(x), iy = Math.floor(y), dx = x - ix, dy = y - iy
  const gradient = (ox, oy) => {
    const hash = table[table[(ix + ox) & 255] ^ ((iy + oy) & 255)] & 3
    return (hash & 1 ? -(dx - ox) : dx - ox) + (hash & 2 ? -(dy - oy) : dy - oy)
  }
  const fade = t => t * t * t * (t * (t * 6 - 15) + 10)
  const mix = (a, b, t) => a + t * (b - a)
  return mix(mix(gradient(0, 0), gradient(0, 1), fade(dy)), mix(gradient(1, 0), gradient(1, 1), fade(dy)), fade(dx)) * Math.SQRT2
}

function perlinOrDerivative(x, y, table, axis) {
  if (axis < 0) return Math.max(-1, Math.min(1, unclampedPerlin(x, y, table)))
  const { step } = slopeSettings
  const dx = axis === 0 ? step : 0, dy = axis === 1 ? step : 0
  return (unclampedPerlin(x + dx, y + dy, table) - unclampedPerlin(x - dx, y - dy, table)) / (2 * step)
}

function blendedPerlin(x, y, offsetX, offsetY, table, { frequency, amplitude, count }, axis = -1) {
  let raw = perlinOrDerivative(x + offsetX, y + offsetY, table, axis)
  if (count === 1 || amplitude === 0) return raw
  let rate = 1, weight = 1, totalWeight = 1
  for (let i = 1; i < count; i++) {
    rate *= frequency
    weight *= amplitude
    const effectiveWeight = axis >= 0 ? weight * rate : weight
    raw += perlinOrDerivative(x * rate + offsetX, y * rate + offsetY, table, axis) * effectiveWeight
    totalWeight += effectiveWeight
  }
  return raw / totalWeight
}

function shapedNoise(shape, x, y, offsetX, offsetY, table, octaves) {
  if (shape === 'slope' || shape === 'directional_slope') {
    const dx = blendedPerlin(x, y, offsetX, offsetY, table, octaves, 0)
    if (shape === 'directional_slope') return Math.min(1, Math.max(-1, dx / slopeSettings.directionalRange))
    const dy = blendedPerlin(x, y, offsetX, offsetY, table, octaves, 1)
    return Math.min(1, Math.hypot(dx, dy) / slopeSettings.magnitudeRange) * 2 - 1
  }
  const raw = blendedPerlin(x, y, offsetX, offsetY, table, octaves)
  return shape === 'valleys' ? Math.abs(raw) * 2 - 1 : shape === 'ridges' ? 1 - Math.abs(raw) * 2 : raw
}

export const noiseSourceIndex = (config, index) => index === 2 && config?.nutrients_share_moisture_noise === true ? 1 : index

export function createTerrainSampler(data = {}) {
  const config = data.generator
  const tables = data.perlin_permutations || []
  const octaves = Array.from({ length: 4 }, (_, i) => noiseOctaves(config?.channels?.[i]))
  const sources = Array.from({ length: 4 }, (_, i) => noiseSourceIndex(config, i))
  return (x, y) => {
    const properties = {}
    for (const [index, name] of ['height', 'moisture', 'nutrients', 'temperature'].entries()) {
      const table = tables[sources[index]], channel = sources[index] + 1
      const settings = config?.channels?.[index]
      const shaped = config && table ? shapedNoise(
        settings?.shape,
        x / Math.max(1, settings?.scale_x_px ?? config.noise_scale_px ?? 384),
        y / Math.max(1, settings?.scale_y_px ?? config.noise_scale_px ?? 384),
        channel * 17.13, -channel * 9.71, table, octaves[index],
      ) : 0
      const value = Math.round((shaped + 1) * 50)
      properties[name] = config && table ? Math.max(0, Math.min(100, 50 + Math.trunc((value - 50) * (settings?.variation_percent ?? config.variation_percent ?? 100) / 100) + (settings?.bias_percent ?? 0))) : 0
    }
    let key = data.default_terrain || 'grassland'
    if (config && tables.length === 4 && contains(config.area, x, y)) {
      const category = classifyTerrain(config, properties.height, properties.moisture)
      key = config.profile?.[category] || category
    }
    for (const layer of data.terrain_layers || []) if (contains(layer.area, x, y)) key = layer.terrain
    return { key, ...properties }
  }
}
