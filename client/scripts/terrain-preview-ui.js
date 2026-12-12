const fields = ['height', 'moisture', 'nutrients', 'temperature']
const fieldLabels = ['高度', '湿度', '养分', '温度']
const labels = { cliff: '悬崖', pond: '水潭', valley: '谷地', swamp: '沼泽', grassland: '草地', wetland: '湿地', wall: '墙' }
const visibleTerrainKeys = previewBundle.generator.biome_rules ? terrainKeys.filter(key => key !== 'cliff') : terrainKeys
const element = id => document.getElementById(id)
const clone = value => JSON.parse(JSON.stringify(value))
const octaveDefaults = { frequency_multiplier: 1, amplitude_multiplier: 1, octaves: 1 }
function withOctaveDefaults(channel) {
  for (const [key, value] of Object.entries(octaveDefaults)) {
    if (channel[key] === undefined) channel[key] = value
  }
  return channel
}
const defaultChannels = () => clone(previewBundle.generator.channels).map(withOctaveDefaults)
const state = { seed: previewBundle.generator.seed, channels: defaultChannels(), active: 0, layer: 'terrain' }
const ranges = [
  ['scale_x_px', '横向尺度 px', 500, 24000, 250],
  ['scale_y_px', '纵向尺度 px', 500, 24000, 250],
  ['variation_percent', '起伏幅度 %', 0, 160, 5],
  ['bias_percent', '整体偏移', -50, 50, 1],
  ['frequency_multiplier', '逐层频率倍率', ...octaveLimits.frequency, 0.01],
  ['amplitude_multiplier', '逐层振幅倍率', ...octaveLimits.amplitude, 0.01],
  ['octaves', '总层数（含原始层）', 1, octaveLimits.maxCount, 1],
]
const builtInSeeds = new Map(previewBundle.seeds.map(({ seed, perlin_permutations }) => [seed, perlin_permutations]))
const settingKeys = new Set(['shape', ...ranges.map(([key]) => key)])
const maxConfigBytes = 1024 * 1024
let importedSeed = null

function readChannels(channels) {
  if (!Array.isArray(channels) || channels.length !== fields.length) throw Error('参数文件需要包含四路噪声配置。')
  return channels.map((raw, i) => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw Error(`${fieldLabels[i]}通道的格式有误。`)
    const channel = withOctaveDefaults(Object.fromEntries(Object.entries(raw).filter(([key]) => settingKeys.has(key))))
    if (!noiseShapes.includes(channel.shape)) throw Error(`${fieldLabels[i]}通道的噪声形态无效。`)
    for (const [key, label, min, max, step] of ranges) {
      const value = channel[key]
      if (!Number.isFinite(value) || value < min || value > max || (Number.isInteger(step) && !Number.isInteger(value))) {
        throw Error(`${fieldLabels[i]}通道的「${label}」须为 ${min}–${max} 范围内的${Number.isInteger(step) ? '整数' : '数值'}。`)
      }
    }
    return channel
  })
}

function validSeed(seed) {
  return typeof seed === 'string' && /^(0|[1-9]\d{0,19})$/.test(seed) && BigInt(seed) <= 0xffff_ffff_ffff_ffffn
}

function validTables(tables) {
  return Array.isArray(tables) && tables.length === fields.length && tables.every(table =>
    Array.isArray(table) && table.length === 256 && new Set(table).size === 256 &&
    table.every(value => Number.isInteger(value) && value >= 0 && value <= 255))
}

function tablesFor(seed) {
  return builtInSeeds.get(seed) ?? (importedSeed && importedSeed.seed === seed ? importedSeed.tables : undefined)
}

function synchronizeSeeds() {
  const options = [...builtInSeeds.keys()]
  if (importedSeed) options.push(importedSeed.seed)
  element('seed').replaceChildren(...options.map(seed => new Option(seed, seed)))
  element('seed').value = state.seed
}

const storageKey = 'life-paper-noise-editor-v4'
try {
  const saved = JSON.parse(localStorage.getItem(storageKey))
  const custom = saved?.importedSeed
  if (validSeed(custom?.seed) && !builtInSeeds.has(custom.seed) && validTables(custom.tables)) importedSeed = custom
  if (tablesFor(saved?.seed)) {
    state.channels = readChannels(saved.channels)
    state.seed = saved.seed
  }
} catch {}
synchronizeSeeds()
element('tabs').innerHTML = fields.map((field, i) => `<button type="button" role="tab" id="tab-${field}" aria-controls="channelPanel" aria-selected="${i === 0}" data-channel="${i}">${fieldLabels[i]}</button>`).join('')
element('noiseGrid').innerHTML = fields.map((field, i) => `<button type="button" data-field="${field}" title="查看${fieldLabels[i]}噪声"><span>${fieldLabels[i]}</span><canvas id="noise-${field}" width="160" height="160"></canvas></button>`).join('')
element('legend').innerHTML = visibleTerrainKeys.map(key => `<span><i style="background:${previewBundle.colors[key]}"></i>${labels[key]}</span>`).join('')
element('controls').innerHTML = ranges.map(([key, label, min, max, step]) => `<div class="control"><label for="${key}">${label}</label><div class="control-row"><input id="${key}" type="range" min="${min}" max="${max}" step="${step}" data-setting="${key}"><input id="number-${key}" type="number" min="${min}" max="${max}" step="${step}" aria-label="${label}" data-setting="${key}"></div></div>`).join('')
const map = element('map'), context = map.getContext('2d')
const buffer = document.createElement('canvas'), bufferContext = buffer.getContext('2d')
const MIN_ZOOM = .01, MAX_ZOOM = 16, GRID_STEP = 1000
const home = { x: previewBundle.size / 2, y: previewBundle.size / 2, zoom: 1 }
const camera = { ...home }
let drag, latestImage, renderedBounds
function viewBounds() {
  const span = previewBundle.size / camera.zoom
  return { left: camera.x - span / 2, top: camera.y - span / 2, span }
}
function zoomBy(factor) {
  const zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, camera.zoom * factor))
  if (zoom === camera.zoom) return
  camera.zoom = zoom
  schedule()
}
function resetView() { Object.assign(camera, home); schedule() }
function synchronizeControls() {
  const channel = state.channels[state.active]
  element('nutrientHint').hidden = state.active !== 2 || !previewBundle.generator.nutrients_share_moisture_noise
  element('shape').value = channel.shape
  for (const [key] of ranges) { element(key).value = channel[key]; element(`number-${key}`).value = channel[key] }
  for (const button of element('tabs').children) {
    button.setAttribute('aria-selected', String(+button.dataset.channel === state.active))
    button.tabIndex = +button.dataset.channel === state.active ? 0 : -1
  }
  element('channelPanel').setAttribute('aria-labelledby', `tab-${fields[state.active]}`)
}
function activate(index) { state.active = index; synchronizeControls() }
function buildData() {
  // Like the client's normal world: the initial overview is not a generation boundary.
  return { generator: { ...previewBundle.generator, area: null, seed: state.seed, channels: clone(state.channels) },
    perlin_permutations: tablesFor(state.seed), default_terrain: previewBundle.default_terrain, terrain_layers: [] }
}
function paintImage(image, canvas) {
  if (buffer.width !== image.width || buffer.height !== image.height) {
    buffer.width = image.width; buffer.height = image.height
  }
  bufferContext.putImageData(image, 0, 0)
  const target = canvas.getContext('2d'); target.imageSmoothingEnabled = false
  target.drawImage(buffer, 0, 0, canvas.width, canvas.height)
}
function paintMap() {
  if (!latestImage) return
  const { left, top, span } = renderedBounds
  const { width, height } = map
  paintImage(latestImage[state.layer], map)
  if (element('grid').checked) {
    context.strokeStyle = 'rgba(255,255,255,.4)'; context.lineWidth = 1; context.beginPath()
    for (let x = Math.ceil(left / GRID_STEP) * GRID_STEP; x < left + span; x += GRID_STEP) {
      const px = (x - left) / span * width
      context.moveTo(px, 0); context.lineTo(px, height)
    }
    for (let y = Math.ceil(top / GRID_STEP) * GRID_STEP; y < top + span; y += GRID_STEP) {
      const py = (y - top) / span * height
      context.moveTo(0, py); context.lineTo(width, py)
    }
    context.stroke()
  }
  if (element('showScale').checked) {
    const cssToCanvas = width / Math.max(map.clientWidth, 1)
    const target = span / width * cssToCanvas * 80
    const magnitude = 10 ** Math.floor(Math.log10(target))
    const distance = ([5, 2, 1].find(n => n * magnitude <= target) ?? 1) * magnitude
    const start = 16 * cssToCanvas, end = start + distance / span * width, y = height - start
    context.save()
    context.fillStyle = context.strokeStyle = '#fff'
    context.shadowColor = '#233629'; context.shadowBlur = 3 * cssToCanvas
    context.lineWidth = 2 * cssToCanvas; context.font = `${12 * cssToCanvas}px monospace`
    context.beginPath()
    context.moveTo(start, y - 5 * cssToCanvas); context.lineTo(start, y)
    context.lineTo(end, y); context.lineTo(end, y - 5 * cssToCanvas)
    context.stroke()
    context.fillText(`${formatWorld(distance)} px`, start, y - 8 * cssToCanvas)
    context.restore()
  }
}
const formatWorld = value => new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 1 }).format(value)
function updateView() {
  const { left, top, span } = renderedBounds
  element('zoomValue').textContent = `${Math.round(camera.zoom * 100)}%`
  element('zoomIn').disabled = camera.zoom >= MAX_ZOOM
  element('zoomOut').disabled = camera.zoom <= MIN_ZOOM
  element('viewSize').textContent = `视野 ${formatWorld(span)} × ${formatWorld(span)} px`
  element('coordinates').textContent = `中心 (${formatWorld(left + span / 2)}, ${formatWorld(top + span / 2)})`
}
function render() {
  const started = performance.now(), resolution = 400
  const sample = createTerrainSampler(buildData())
  const keys = [], counts = {}
  latestImage = Object.fromEntries(['terrain', ...fields].map(key => [key, context.createImageData(resolution, resolution)]))
  renderedBounds = viewBounds()
  const { left, top, span } = renderedBounds
  const step = span / resolution
  for (let y = 0; y < resolution; y++) for (let x = 0; x < resolution; x++) {
    const value = sample(Math.floor(left + (x + .5) * step), Math.floor(top + (y + .5) * step))
    keys.push(value.key); counts[value.key] = (counts[value.key] || 0) + 1
    const offset = (y * resolution + x) * 4
    latestImage.terrain.data.set([...previewBundle.palette[value.key], 255], offset)
    for (const field of fields) {
      const shade = Math.round(value[field] * 2.55)
      latestImage[field].data.set([shade, shade, shade, 255], offset)
    }
  }
  paintMap()
  updateView()
  for (const field of fields) paintImage(latestImage[field], element(`noise-${field}`))
  element('stats').innerHTML = visibleTerrainKeys.map(key => `<span>${labels[key]}<b>${((counts[key] || 0) / keys.length * 100).toFixed(1)}%</b></span>`).join('')
  const latestRegions = measureRegions(keys, resolution, span)
  const land = latestRegions.filter(region => !['pond', 'wall', 'cliff'].includes(region.terrain))
  const rows = land.slice(0, 12)
  element('regions').innerHTML = rows.map(region => `<tr><td>${labels[region.terrain]}</td><td>${formatWorld(region.width_px)}</td><td>${formatWorld(region.height_px)}</td><td>${(region.area_px2 / 1e6).toFixed(2)}</td><td>${region.touches_map_edge ? '是' : '否'}</td></tr>`).join('')
  const area = land.reduce((sum, r) => sum + r.area_px2, 0)
  const near = land.filter(r => r.width_px >= 3000 && r.width_px <= 5000 && r.height_px >= 3000 && r.height_px <= 5000)
  const percent = area ? near.reduce((sum, r) => sum + r.area_px2, 0) / area * 100 : 0
  element('areaStats').textContent = `长宽均为 3000–5000 px：${near.length} 个区域，占可通行陆地面积 ${percent.toFixed(1)}%`
  element('status').textContent = `种子 ${state.seed} · ${Math.round(performance.now() - started)} ms`
  try { localStorage.setItem(storageKey, JSON.stringify({ seed: state.seed, channels: state.channels, importedSeed })) } catch {}
  window.terrainPreviewState = clone({ ...state, view: { ...camera, ...renderedBounds } })
}
let pending = false
function schedule() {
  if (pending) return
  pending = true
  requestAnimationFrame(() => { pending = false; render() })
}
for (const button of element('tabs').children) {
  button.addEventListener('click', () => activate(+button.dataset.channel))
  button.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return
    event.preventDefault()
    activate(event.key === 'Home' ? 0 : event.key === 'End' ? 3 : (state.active + (event.key === 'ArrowRight' ? 1 : 3)) % 4)
    element(`tab-${fields[state.active]}`).focus()
  })
}
for (const button of element('noiseGrid').children) button.addEventListener('click', () => {
  state.layer = button.dataset.field; element('layer').value = state.layer; activate(fields.indexOf(state.layer)); paintMap()
})
for (const input of element('controls').querySelectorAll('input')) input.addEventListener('input', () => {
  if (input.value === '' || !Number.isFinite(+input.value)) return
  const bounded = Math.max(+input.min, Math.min(+input.max, +input.value))
  const value = Number.isInteger(+input.step) ? Math.round(bounded) : +bounded.toFixed(2)
  state.channels[state.active][input.dataset.setting] = value
  const paired = input.type === 'range' ? element(`number-${input.dataset.setting}`) : element(input.dataset.setting)
  paired.value = value; element('preset').value = 'custom'; schedule()
})
element('shape').addEventListener('change', event => { state.channels[state.active].shape = event.target.value; element('preset').value = 'custom'; schedule() })
element('seed').addEventListener('change', event => { state.seed = event.target.value; schedule() })
element('layer').addEventListener('change', event => { state.layer = event.target.value; paintMap() })
element('preset').addEventListener('change', event => {
  const shape = event.target.value
  if (shape === 'custom') return
  state.channels = defaultChannels()
  Object.assign(state.channels[0], previewBundle.presets[shape])
  activate(0); schedule()
})
for (const id of ['grid', 'showScale']) element(id).addEventListener('change', paintMap)
element('reset').addEventListener('click', () => {
  state.channels = defaultChannels(); state.seed = previewBundle.generator.seed; state.layer = 'terrain'
  element('seed').value = state.seed; element('layer').value = state.layer; element('preset').value = 'custom'
  activate(0); resetView()
})
function download(url, name) { const link = document.createElement('a'); link.href = url; link.download = name; link.click() }
const configInput = element('configFile')
element('loadConfig').addEventListener('click', () => configInput.click())
configInput.addEventListener('change', async () => {
  const file = configInput.files[0]
  if (!file) return
  configInput.value = ''
  const status = element('importStatus')
  const button = element('loadConfig')
  button.disabled = true
  status.textContent = ''
  try {
    if (file.size > maxConfigBytes) throw Error('参数文件大小须在 1 MiB 以内。')
    const content = await file.text()
    let data
    try {
      // Exports encode u64 seeds as JSON integers. Read the original token to avoid Number rounding.
      data = JSON.parse(content, (key, value, context) => key === 'seed' && typeof value === 'number'
        ? (context?.source ?? (Number.isSafeInteger(value) ? String(value) : null))
        : value)
    } catch {
      throw Error('文件不是有效的 JSON。')
    }
    const seed = data?.generator?.seed
    if (!validSeed(seed)) throw Error('种子须为有效的无符号 64 位整数；大整数也可用十进制字符串表示。')
    const channels = readChannels(data.generator.channels)
    const builtIn = builtInSeeds.get(seed)
    const tables = data.perlin_permutations
    if (tables !== undefined && !validTables(tables)) throw Error('柏林噪声置换表格式有误。')
    if (!builtIn && !tables) throw Error('此种子不在内置列表中，参数文件须包含柏林噪声置换表。')
    if (builtIn && tables && !builtIn.every((table, i) => table.every((value, j) => value === tables[i][j]))) {
      throw Error('文件中的柏林噪声置换表与该内置种子不一致。')
    }
    if (!builtIn) importedSeed = { seed, tables }
    state.seed = seed
    state.channels = channels
    synchronizeSeeds()
    element('preset').value = 'custom'
    synchronizeControls()
    schedule()
    status.textContent = `已导入「${file.name}」，种子 ${seed}。`
  } catch (error) {
    status.textContent = `导入失败：${error.message}`
  } finally {
    button.disabled = false
  }
})
element('saveMap').addEventListener('click', () => download(map.toDataURL('image/png'), `terrain-${state.seed}-${state.layer}.png`))
element('saveConfig').addEventListener('click', () => {
  const data = buildData()
  const text = JSON.stringify(data, null, 2).replace(`"seed": "${state.seed}"`, `"seed": ${state.seed}`)
  const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }))
  download(url, `terrain-${state.seed}.json`); setTimeout(() => URL.revokeObjectURL(url), 1000)
})
const shapeLabels = { natural: '默认 · 大片地形', bands: '谷带 · 长条', loops: '谷带 · 弯曲与闭环', ridges: '脊带 · 山脉', slope: '全向坡度', 'directional-slope': '横向斜率' }
element('presets').innerHTML = previewBundle.reports.filter(report => report.shape !== 'default').map(report => `<article><h3>${shapeLabels[report.shape]}</h3><a href="${report.id}.png"><img src="${report.id}.png" alt="${shapeLabels[report.shape]}地图" loading="lazy"></a><p>种子 ${report.seed} · 水域 ${report.percentages.pond.toFixed(1)}%</p></article>`).join('')
element('zoomIn').addEventListener('click', () => zoomBy(1.4))
element('zoomOut').addEventListener('click', () => zoomBy(1 / 1.4))
map.addEventListener('wheel', event => {
  if (!event.deltaY) return
  event.preventDefault()
  zoomBy(event.deltaY < 0 ? 1.12 : .89)
}, { passive: false })
element('resetView').addEventListener('click', resetView)
map.addEventListener('pointerdown', event => {
  if (drag || event.button !== 0) return
  drag = { id: event.pointerId, x: event.clientX, y: event.clientY }
  map.setPointerCapture(drag.id)
})
map.addEventListener('pointermove', event => {
  if (drag?.id !== event.pointerId) return
  const rect = map.getBoundingClientRect(), { span } = viewBounds()
  camera.x -= (event.clientX - drag.x) * span / rect.width
  camera.y -= (event.clientY - drag.y) * span / rect.height
  drag.x = event.clientX; drag.y = event.clientY
  schedule()
})
for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
  map.addEventListener(type, event => { if (drag?.id === event.pointerId) drag = null })
}
new ResizeObserver(paintMap).observe(map)

synchronizeControls(); render()
