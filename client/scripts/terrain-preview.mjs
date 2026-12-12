import { execFileSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import path from 'node:path'
import assert from 'node:assert/strict'
import { createTerrainSampler, terrainKeys } from '../src/rendering/terrain.js'
import { measureRegions } from './terrain-regions.mjs'

const root = fileURLToPath(new URL('../../', import.meta.url))
const output = path.join(root, 'map_previews')
const index = path.join(output, 'index.html')
const read = relative => readFileSync(path.join(root, relative), 'utf8')
function writePreviewHtml(bundle) {
  const inline = [read('client/src/rendering/terrain.js'), read('client/scripts/terrain-regions.mjs')].map(text => text.replaceAll('export ', '')).join('\n')
  const ui = read('client/scripts/terrain-preview-ui.js')
  const html = read('client/scripts/terrain-preview.html').replace('<!--TERRAIN_SCRIPT-->', () => `<script>${inline}\nconst previewBundle=${JSON.stringify(bundle)};\n${ui}</script>`)
  writeFileSync(index, html)
}
// Rebuild the standalone page after UI changes, reusing the exported terrain fixtures.
if (process.argv.includes('--html-only')) {
  const bundle = /^const previewBundle=(.+);\r?$/m.exec(readFileSync(index, 'utf8'))
  assert(bundle, 'Run the full terrain export before using --html-only')
  writePreviewHtml(JSON.parse(bundle[1]))
  process.exit(0)
}

const require = createRequire(import.meta.url)
const { PNG } = require(process.env.PNG_MODULE || 'pngjs')
mkdirSync(output, { recursive: true })
const { generator, default_terrain, terrain_layers, seeds, octave_channels } = JSON.parse(execFileSync('cargo', ['run', '--offline', '--quiet', '-p', 'server', '--example', 'terrain_preview'], { cwd: root, encoding: 'utf8', maxBuffer: 4 * 1024 * 1024 }))
const { channels, area } = generator
const source = readFileSync(path.join(root, 'server/src/domain/terrain/builtin.rs'), 'utf8')
const colors = Object.fromEntries([...source.matchAll(/visual\(&mut registry, "([^"]+)", "(#[\da-f]+)"/g)].map(([, key, color]) => [key, color]))
const palette = Object.fromEntries(Object.entries(colors).map(([key, hex]) => [key, [1, 3, 5].map(offset => parseInt(hex.slice(offset, offset + 2), 16))]))
const size = area.size_x_px, resolution = 800
const fields = ['height', 'moisture', 'nutrients', 'temperature']
function data(seed, settings, layers = []) {
  return { generator: { ...generator, seed: seed.seed, channels: settings },
    perlin_permutations: seed.perlin_permutations, default_terrain, terrain_layers: layers }
}
for (const seed of seeds) {
  const legacy = createTerrainSampler({ generator: { noise_scale_px: 384, variation_percent: 100 }, perlin_permutations: seed.perlin_permutations })
  for (const reference of seed.samples) {
    const value = legacy(reference.x, reference.y)
    assert.deepEqual(fields.map(key => value[key]), reference.values, 'Legacy sampler must match noise-rs')
  }
  for (const reference of seed.shaped_samples) {
    const settings = structuredClone(channels)
    settings[0].shape = reference.shape
    const value = createTerrainSampler(data(seed, settings))(reference.x, reference.y)
    assert.deepEqual(fields.map(key => value[key]), reference.values, 'Shaped channels must match noise-rs')
  }
  const layered = createTerrainSampler(data(seed, octave_channels))
  for (const reference of seed.octave_samples) {
    const value = layered(reference.x, reference.y)
    assert.deepEqual(fields.map(key => value[key]), reference.values, 'Multi-octave channels must match noise-rs')
  }
}
const cases = []
const presets = {
  bands: { shape: 'valleys', scale_x_px: 6000, scale_y_px: 16000 },
  loops: { shape: 'valleys', scale_x_px: 8000, scale_y_px: 8000 },
  ridges: { shape: 'ridges' },
  slope: { shape: 'slope' },
  'directional-slope': { shape: 'directional_slope' },
}
for (const seed of seeds) cases.push({ id: `natural-seed-${seed.seed}`, data: data(seed, channels), shape: 'natural', seed: seed.seed })
for (const seed of seeds) for (const [shape, overrides] of Object.entries(presets)) {
  const settings = structuredClone(channels)
  Object.assign(settings[0], overrides)
  cases.push({ id: `${shape}-seed-${seed.seed}`, data: data(seed, settings), shape, seed: seed.seed })
}
cases.push({ id: 'tuned-world', data: data(seeds[0], channels, terrain_layers), shape: 'default', seed: seeds[0].seed })
const reports = []
for (const preset of cases) {
  const sample = createTerrainSampler(preset.data)
  const png = new PNG({ width: resolution, height: resolution })
  const counts = {}, keys = []
  const fieldsPng = preset.id === 'tuned-world' ? Object.fromEntries(fields.map(key => [key, new PNG({ width: resolution, height: resolution })])) : null
  for (let y = 0; y < resolution; y++) for (let x = 0; x < resolution; x++) {
    const value = sample(Math.floor((x + .5) * size / resolution), Math.floor((y + .5) * size / resolution))
    keys.push(value.key)
    counts[value.key] = (counts[value.key] || 0) + 1
    const offset = (y * resolution + x) * 4
    png.data.set([...palette[value.key], 255], offset)
    if (fieldsPng) for (const [name, field] of Object.entries(fieldsPng)) {
      const shade = Math.round(value[name] * 2.55)
      field.data.set([shade, shade, shade, 255], offset)
    }
  }
  writeFileSync(path.join(output, `${preset.id}.png`), PNG.sync.write(png))
  if (fieldsPng) for (const [name, field] of Object.entries(fieldsPng)) writeFileSync(path.join(output, `noise-${name}.png`), PNG.sync.write(field))
  const categories = new Set([...terrainKeys, ...Object.keys(counts)])
  const percentages = Object.fromEntries(Array.from(categories, key => [key, +((counts[key] || 0) * 100 / keys.length).toFixed(3)]))
  reports.push({ id: preset.id, seed: preset.seed, shape: preset.shape, percentages, regions: measureRegions(keys, resolution, size) })
  writeFileSync(path.join(output, `${preset.id}.json`), JSON.stringify(preset.data, null, 2).replace(`"seed": "${preset.seed}"`, `"seed": ${preset.seed}`))
}
writeFileSync(path.join(output, 'statistics.json'), JSON.stringify(reports, null, 2))
writePreviewHtml({ seeds, generator, default_terrain, palette, colors, reports, size, presets })
console.log(`Exported ${cases.length} maps and four noise fields. Rust/JS legacy, shaped and multi-octave reference samples match.`)
