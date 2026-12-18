<script setup>
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import * as THREE from 'three'
import { ZoomIn, ZoomOut, LocateFixed } from 'lucide-vue-next'
import { useDataStore } from '../stores/data'
import { organismRenderParts } from '../rendering/organism'
import { advanceOrgans } from '../rendering/organMotion'
import { createOrganismMesh } from '../rendering/organismThree'
import { createTerrainMaterial } from '../rendering/terrainMaterial'
import { createTerrainSampler } from '../rendering/terrain'

import { matterAt } from '../rendering/matter'
import { regionFor, useMatterLayer } from '../rendering/matterLayer'

const props = defineProps({ worldId: [String, Number], followId: String, replay: Boolean, replayMatter: Object, segment: Object, liveInterval: Number, running: Boolean, ground: Object, showOrganisms: { type: Boolean, default: true }, showMatter: { type: Boolean, default: true }, organisms: { type: Array, default: () => [] } })
const catalog = useDataStore().allComponents
const emit = defineEmits(['tile-hover', 'stop-follow'])
const host = ref(null)
const hovered = ref(null)
const tipAnchor = ref({})
const tile = shallowRef(null), regions = shallowRef(null)
const names = { monosaccharide: '单糖', polysaccharide: '多糖', cellulose: '纤维素', water: '水' }
const mass = n => n > 0 && n < .00001 ? '<0.00001' : Number(n.toFixed(5)).toLocaleString(undefined, { maximumFractionDigits: 5 })
const soup = computed(() => {
  const point = tile.value
  if (!point || !props.worldId || !props.showMatter) return null
  if (props.replay && !props.replayMatter) return null
  const region = props.replay ? props.replayMatter : regions.value?.get(regionFor(point.x, point.y).key)
  if (!region) return { status: region === null ? '同步失败，正在重试' : '同步中…' }
  const rows = matterAt(point, region)
  return { rows, estimated: props.replay && !region.complete, total: rows.reduce((sum, [, mg]) => sum + mg, 0) }
})
let cursor = null
function clearHover() { cursor = null; hovered.value = null; tile.value = null; emit("tile-hover", null) }
const storage = computed(() => {
  const item = hovered.value
  if (!item) return null
  let energy = 0, capacity = 0
  const matter = new Map(), gas = new Map()
  for (const state of Object.values(item.component_states || {})) {
    energy += state.energy_mj ?? 0
    capacity += state.properties?.energy_capacity_mj ?? 0
    for (const [key, totals] of [["non_gas_contents_mg", matter], ["gas_contents_ul", gas]]) {
      for (const [id, amount] of Object.entries(state.container?.[key] || {}))
        if (amount > 0) totals.set(id, (totals.get(id) || 0) + amount)
    }
  }
  return { energy, capacity, matter: [...matter], gas: [...gas] }
})
const zoomPercent = ref(100)
const MIN_ZOOM = 0.01
const scaleLabel = ref(50)
const scaleWidth = ref(60)
let changeZoom, resetView, resizeObserver
let renderer, camera, frame, resize, pointerDown, pointerMove, pointerUp, pointerHover, wheel
let layerGroups, organismGroup, terrainAt
let disposeScene
let centerOnPosition
const DEFAULT_HALF_VIEW = 160
defineExpose({ focusPosition: position => centerOnPosition?.(position) })

onMounted(() => {
  const scene = new THREE.Scene()
  camera = new THREE.OrthographicCamera(-DEFAULT_HALF_VIEW, DEFAULT_HALF_VIEW, DEFAULT_HALF_VIEW, -DEFAULT_HALF_VIEW, 0.1, 100); camera.position.z = 10
  renderer = new THREE.WebGLRenderer({ antialias: false, alpha: true }); renderer.setPixelRatio(Math.min(devicePixelRatio, 2)); renderer.setClearColor(0, 0); host.value.appendChild(renderer.domElement)
  resize = () => {
    const { width, height } = host.value.getBoundingClientRect()
    const aspect = Math.max(width, 1) / Math.max(height, 1)
    const halfWidth = DEFAULT_HALF_VIEW * Math.max(1, aspect)
    const halfHeight = DEFAULT_HALF_VIEW * Math.max(1, 1 / aspect)
    camera.left = -halfWidth; camera.right = halfWidth
    camera.top = halfHeight; camera.bottom = -halfHeight
    camera.updateProjectionMatrix(); requestRender()
  }
  window.addEventListener('resize', resize)

  layerGroups = { ground: new THREE.Group(), matter: new THREE.Group(), organism: new THREE.Group() }; scene.add(layerGroups.ground, layerGroups.matter, layerGroups.organism); organismGroup = layerGroups.organism
  const matterLayer = useMatterLayer(props, tile, camera, layerGroups.matter, requestRender)
  regions.value = matterLayer.regions
  const map = new THREE.Mesh(new THREE.PlaneGeometry(1, 1))
  layerGroups.ground.add(map)
  disposeScene = () => scene.traverse(node => { node.geometry?.dispose(); node.material?.dispose() })
  const applyLayerVisibility = () => {
    Object.entries(layerGroups).forEach(([name, group]) => {
      group.visible = name === 'ground' || (name === 'organism' ? props.showOrganisms : props.showMatter)
      // Ground is always the base. Apply order to nested groups as well: Three.js
      // inherits groupOrder from the nearest Group during its render traversal.
      const order = name === 'ground' ? 0 : name === 'organism' ? 20 : 10
      group.traverse(node => {
        node.renderOrder = order + (node.userData.partOrder || 0)
        if (!node.material) return
        node.material.depthTest = false
        node.material.depthWrite = false
        node.material.side = THREE.DoubleSide
      })
    })
  }
  watch(() => props.ground, data => {
    map.material.dispose()
    map.material = createTerrainMaterial(data || {})
    tile.value = null
    terrainAt = createTerrainSampler(data || {})
    emit('tile-hover', null)
    requestRender()
  }, { immediate: true })

  const ray = new THREE.Raycaster(), ndc = new THREE.Vector2()
  function pick() {
    hovered.value = null
    if (!cursor) return
    const r = host.value.getBoundingClientRect()
    const x = cursor.x - r.left, y = cursor.y - r.top
    if (x < 0 || y < 0 || x > r.width || y > r.height) return
    const leftHalf = x <= r.width / 2, topHalf = y <= r.height / 2
    tipAnchor.value = {
      [leftHalf ? "left" : "right"]: ((leftHalf ? x : r.width-x) + 12) + "px",
      [topHalf ? "top" : "bottom"]: ((topHalf ? y : r.height-y) + 12) + "px",
      maxWidth: Math.min(320, Math.max(x, r.width-x)-16) + "px"
    }
    const tx = Math.floor(camera.position.x + (x/r.width - .5) * 2 * camera.right / camera.zoom)
    const ty = Math.floor(-camera.position.y + (y/r.height - .5) * 2 * camera.top / camera.zoom)
    if (tile.value?.x !== tx || tile.value?.y !== ty) {
      tile.value = { x: tx, y: ty, ...terrainAt(tx, ty) }
      emit('tile-hover', tile.value)
    }
    if (!props.showOrganisms) return
    ndc.set((cursor.x-r.left)/r.width*2-1, 1-(cursor.y-r.top)/r.height*2)
    ray.setFromCamera(ndc, camera)
    let node = ray.intersectObjects(organismGroup.children, true)[0]?.object
    while (node && !node.userData.organism) node = node.parent
    hovered.value = node?.userData.organism ?? null
  }
  const drawSize = new THREE.Vector2()
  // Use the model layout in both live and replay views while drift is disabled.
  const organDriftEnabled = false
  let lastTime = 0
  function updateInteriors(now) {
    if (!organDriftEnabled || !props.showOrganisms) return false
    const dt = props.running && lastTime ? Math.min(.05,(now-lastTime)/1000) : 0
    let active = false
    for (const creature of organismGroup.children) {
      const a = -creature.rotation.z, c = Math.cos(a), s = Math.sin(a)
      for (const body of creature.userData.hosts.values()) {
        const x = creature.position.x + c*body.x - s*body.y
        const y = creature.position.y - s*body.x - c*body.y
        const radius = body.size.width_px/2
        const half = Math.max(0,body.size.length_px/2-radius)
        const angle = a + body.angle
        if (Math.abs(x-camera.position.x) > camera.right/camera.zoom + radius + half*Math.abs(Math.cos(angle)) ||
            Math.abs(y-camera.position.y) > camera.top/camera.zoom + radius + half*Math.abs(Math.sin(angle))) continue
        active = true
        advanceOrgans(body.organs,half,radius-1.5,dt)
        const cos = Math.cos(body.angle), sin = Math.sin(body.angle)
        for (const p of body.organs) {
          const dx = body.x + cos*p.x - sin*p.y - p.originX
          const dy = body.y + sin*p.x + cos*p.y - p.originY
          for (const mesh of p.meshes) mesh.position.set(dx,dy,0)
        }
      }
    }
    return active && props.running
  }
  function pose(item) {
    return {
      x: item.motion?.x ?? item.position?.x ?? item.x ?? 0,
      y: -(item.motion?.y ?? item.position?.y ?? item.y ?? 0),
      angle: -(item.motion?.angle_rad ?? ((item.rotation_mdeg || 0) * Math.PI / 180000))
    }
  }

  // Only animate Three.js transforms; snapshots remain authoritative.
  function updateMotion(now) {
    let active = false
    for (const { mesh, from, to, clock, arms } of creatures.values()) {
      const elapsed = clock?.interval ? (now - clock.start) / clock.interval : 0
      const t = clock ? THREE.MathUtils.clamp(clock.progress + elapsed, 0, 1) : 1
      mesh.position.set(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t, 0)
      const delta = to.angle - from.angle
      mesh.rotation.z = from.angle + Math.atan2(Math.sin(delta), Math.cos(delta)) * t
      for (const { arm, angle, length, turn, extension } of arms) {
        arm.set(angle + turn * t, length + extension * t)
        if (clock?.interval && t < 1 && (turn || extension)) active = true
      }
      if (clock?.interval && t < 1 && (from.x !== to.x || from.y !== to.y || delta !== 0)) active = true
    }
    return active
  }

  function requestRender() {
    if (frame != null) return
    frame = requestAnimationFrame(now => {
      frame = null
      zoomPercent.value = camera.zoom * 100
      const unitsPerPixel = (camera.right - camera.left) / camera.zoom / Math.max(host.value.clientWidth, 1)
      const target = unitsPerPixel * 80
      const magnitude = 10 ** Math.floor(Math.log10(target))
      scaleLabel.value = [5, 2, 1].map(n => n * magnitude).find(n => n <= target) || magnitude
      scaleWidth.value = scaleLabel.value / unitsPerPixel
      const moving = updateMotion(now)
      // Sample the interpolated mesh, not the next tick's authoritative position.
      const tracked = props.followId && creatures.get(props.followId)?.mesh
      if (tracked) camera.position.set(tracked.position.x, tracked.position.y, camera.position.z)
      map.position.set(camera.position.x, camera.position.y, 0)
      map.scale.set((camera.right - camera.left) / camera.zoom, (camera.top - camera.bottom) / camera.zoom, 1)
      const { width, height } = host.value.getBoundingClientRect()
      const current = renderer.getSize(drawSize)
      if (current.x !== width || current.y !== height) renderer.setSize(width, height)
      const ringsMoving = matterLayer.update(now)
      const animate = updateInteriors(now) || moving || ringsMoving
      lastTime = animate ? now : 0
      renderer.render(scene, camera)
      if (cursor) pick()
      if (animate) requestRender()
    })
  }
  resize()
  resizeObserver = new ResizeObserver(resize)
  resizeObserver.observe(host.value)

  let dragging = false; let startX = 0; let startY = 0; let startCameraX = 0; let startCameraY = 0
  pointerDown = event => { clearHover(); dragging = true; startX = event.clientX; startY = event.clientY; startCameraX = camera.position.x; startCameraY = camera.position.y; host.value.setPointerCapture(event.pointerId) }
  pointerHover = event => { const rect = host.value.getBoundingClientRect(); const worldX = camera.position.x + (event.clientX - rect.left - rect.width / 2) * (camera.right - camera.left) / camera.zoom / rect.width; const worldY = camera.position.y - (event.clientY - rect.top - rect.height / 2) * (camera.top - camera.bottom) / camera.zoom / rect.height; const x = Math.floor(worldX); const y = Math.floor(-worldY); const info = terrainAt?.(x, y); if (info) emit('tile-hover', { x, y, ...info }) }
  pointerMove = event => {
    if (!dragging && event.target !== renderer.domElement) { clearHover(); return }
    if (dragging) {
      if (props.followId) emit('stop-follow')
      const rect = host.value.getBoundingClientRect()
      const scaleX = (camera.right - camera.left) / camera.zoom / rect.width
      const scaleY = (camera.top - camera.bottom) / camera.zoom / rect.height
      camera.position.x = startCameraX - (event.clientX - startX) * scaleX
      camera.position.y = startCameraY + (event.clientY - startY) * scaleY
      requestRender()
    }
    if (!dragging && event.pointerType !== "touch") { cursor = { x:event.clientX, y:event.clientY }; pick() }
    if (!cursor) pointerHover(event)
  }
  pointerUp = event => {
    dragging = false
    if (event.type === 'pointerup' && event.pointerType === 'mouse') {
      cursor = { x: event.clientX, y: event.clientY }
      pick()
    }
  }
  let homePosition = { x: 0, y: 0 }
  centerOnPosition = position => {
    if (!Number.isFinite(position?.x) || !Number.isFinite(position?.y)) return
    dragging = false
    homePosition = { ...position }
    camera.position.x = position.x
    camera.position.y = -position.y
    emit('tile-hover', null)
    requestRender()
  }
  changeZoom = factor => { camera.zoom = Math.min(16, Math.max(MIN_ZOOM, camera.zoom * factor)); camera.updateProjectionMatrix(); requestRender() }
  resetView = () => { if (props.followId) emit('stop-follow'); camera.zoom = 1; camera.updateProjectionMatrix(); centerOnPosition(homePosition) }
  wheel = event => { event.preventDefault(); changeZoom(event.deltaY < 0 ? 1.12 : .89) }
  host.value.addEventListener('pointerdown', pointerDown); host.value.addEventListener('pointermove', pointerMove); host.value.addEventListener('pointerup', pointerUp); host.value.addEventListener('pointercancel', pointerUp); host.value.addEventListener('wheel', wheel, { passive: false })
  watch(() => props.running, () => { lastTime = 0; requestRender() })
  watch(() => props.followId, requestRender)
  watch([() => props.showOrganisms, () => props.showMatter, () => props.worldId, () => props.replay], () => { applyLayerVisibility(); requestRender() }, { immediate: true })
  // Keep meshes and their local motion through position and storage polling.
  const creatures = new Map()
  watch([() => props.organisms, catalog, () => props.segment, () => props.replay, () => props.running], ([list]) => {
    const upcoming = new Map(props.segment?.next.map(item => [item.id, item]) ?? [])
    const start = performance.now()
    const definitions = new Map(catalog.value.map(definition => [definition.id, definition]))
    const catalogKey = JSON.stringify(catalog.value)
    const live = new Set()
    for (const item of list) {
      const key = item.id ?? item
      const composition = item.composition || item.model?.composition || {}
      const signature = JSON.stringify(composition)
      const cached = creatures.get(key)
      let creature = cached?.mesh
      if (!cached || cached.signature !== signature || cached.catalogKey !== catalogKey) {
        creature = createOrganismMesh(organismRenderParts(composition, definitions, item.component_states))
        creatures.set(key, { mesh: creature, signature, catalogKey })
      }
      live.add(creature)
      const entry = creatures.get(key)
      const current = pose(item)
      if (props.replay) {
        entry.from = current
        entry.to = upcoming.has(key) ? pose(upcoming.get(key)) : current
        entry.clock = props.segment
      } else if (cached && !cached.replay && props.running && props.liveInterval) {
        const old = cached.mesh
        entry.from = { x: old.position.x, y: old.position.y, angle: old.rotation.z }
        entry.to = current
        entry.clock = { start, interval: props.liveInterval, progress: 0 }
      } else {
        entry.from = entry.to = current
        entry.clock = null
      }
      entry.arms = []
      for (const [id, arm] of creature.userData.antennae) {
        const currentState = item.component_states?.[id]?.antenna ?? [0, 2]
        const [angle, length] = !props.replay && entry.clock
          ? cached.mesh.userData.antennae.get(id)?.state ?? currentState : currentState
        const [targetAngle, targetLength] = upcoming.get(key)?.component_states?.[id]?.antenna ?? currentState
        const turn = THREE.MathUtils.euclideanModulo(targetAngle - angle + 180, 360) - 180
        entry.arms.push({ arm, angle, length, turn, extension: targetLength - length })
      }
      entry.replay = props.replay
      creature.userData.organism = item
      if (!creature.parent) organismGroup.add(creature)
    }
    for (const mesh of [...organismGroup.children]) {
      if (live.has(mesh)) continue
      organismGroup.remove(mesh)
      mesh.traverse(node => { node.geometry?.dispose(); node.material?.dispose() })
    }
    for (const [key,entry] of creatures) if (!live.has(entry.mesh)) creatures.delete(key)
    applyLayerVisibility()
    requestRender()
  }, { deep: true, immediate: true })
})

onBeforeUnmount(() => { cancelAnimationFrame(frame); resizeObserver?.disconnect(); disposeScene?.(); if (resize) window.removeEventListener('resize', resize); if (host.value) { host.value.removeEventListener('pointerdown', pointerDown); host.value.removeEventListener('pointermove', pointerMove); host.value.removeEventListener('pointerup', pointerUp); host.value.removeEventListener('pointercancel', pointerUp); host.value.removeEventListener('wheel', wheel) }; if (renderer) renderer.dispose() })
</script>

<template>
  <div ref="host" class="world-canvas" @pointerleave="clearHover">
    <aside v-if="storage || soup" class="storage-tip" :style="tipAnchor" role="tooltip">
      <template v-if="storage">
      <strong>{{ hovered.name || hovered.model?.name || "生物" }}</strong>
      <div>能量：{{ storage.energy }}<template v-if="storage.capacity"> / {{ storage.capacity }}</template> mJ</div>
      <div>物质：<span v-if="!storage.matter.length">空</span><span v-for="[id,n] in storage.matter" :key="id">{{ id }} {{ n.toLocaleString() }} mg </span></div>
      <div>气体：<span v-if="!storage.gas.length">空</span><span v-for="[id,n] in storage.gas" :key="id">{{ id }} {{ n.toLocaleString() }} µL </span></div>
      </template>
      <section v-if="soup" :class="{ divided: storage }">
        <strong>环境余量 · {{ tile.x }}, {{ tile.y }}</strong>
        <div v-if="soup.status">{{ soup.status }}</div>
        <template v-else>
          <div class="mass-row"><b>{{ soup.estimated ? '估算合计' : '合计' }}</b><b>{{ mass(soup.total) }} mg</b></div>
          <div v-for="[id,n] in soup.rows" :key="id" class="mass-row">
            <span>{{ names[id] || id }}</span><span>{{ mass(n) }} mg</span>
          </div>
        </template>
      </section>
    </aside>
    <div class="map-controls">
    <div class="map-scale" :style="{ width: `${scaleWidth}px` }"><span>{{ scaleLabel }} px</span></div>
    <div class="map-navigation" @pointerenter="clearHover" @pointerdown.stop @pointermove.stop @wheel.stop.prevent>
      <button type="button" title="放大" aria-label="放大" :disabled="zoomPercent >= 1600" @click="changeZoom(1.4)"><ZoomIn :size="18" /></button>
      <span class="map-zoom">{{ zoomPercent > 1 ? Math.max(2, Math.round(zoomPercent)) : 1 }}%</span>
      <button type="button" title="缩小" aria-label="缩小" :disabled="zoomPercent <= MIN_ZOOM * 100" @click="changeZoom(1 / 1.4)"><ZoomOut :size="18" /></button>
      <button type="button" title="回到初始视野" aria-label="回到初始视野" @click="resetView()"><LocateFixed :size="18" /></button>
      <slot name="controls" />
    </div>
    </div>
  </div>
</template>

<style scoped>
.world-canvas { position: relative; overflow: hidden; }
.world-canvas :deep(canvas) { display: block; }
.storage-tip { position:absolute; width:max-content; z-index:5; pointer-events:none; max-width:min(320px,90%); padding:10px 14px; color:#dcebf4; background:#101d2af2; border:1px solid #476374; border-radius:6px; font-size:12px; line-height:1.6; overflow-wrap:anywhere; }
.mass-row { display:flex; justify-content:space-between; gap:18px; font-variant-numeric:tabular-nums; }
.divided { margin-top:6px; padding-top:6px; border-top:1px solid #ffffff30; }
.storage-tip strong { color:#85e2db; }
.map-controls { position: absolute; right: 12px; bottom: 12px; z-index: 2; display: flex; flex-direction: column; align-items: flex-end; gap: 8px; pointer-events: none; }
.map-navigation { display: flex; align-items: center; padding: 3px; gap: 2px; background: rgba(11, 20, 31, .82); color: #e0edf6; border: 1px solid #ffffff26; border-radius: 8px; backdrop-filter: blur(10px); box-shadow: 0 2px 8px #0004; cursor: default; pointer-events: auto; }
.map-navigation button { display: grid; place-items: center; width: 32px; height: 32px; padding: 0; border: 0; border-radius: 4px; background: transparent; color: #344939; cursor: pointer; }
.map-navigation button, .map-zoom { color: #e0edf6 !important; }
.map-navigation button:hover { background: #ffffff20; }
.map-navigation button:disabled { opacity: .35; cursor: default; }
.map-navigation button:focus-visible { outline: 2px solid #3c7364; outline-offset: -2px; }
.map-zoom { width: 44px; text-align: center; font: 11px monospace; color: #435449; }
.map-scale { position: relative; margin-right: 4px; height: 7px; border: solid #fff; border-width: 0 1px 2px; filter: drop-shadow(0 1px 1px #233629); }
.map-scale span { position: absolute; bottom: 6px; right: 0; white-space: nowrap; color: white; font: 11px monospace; }
</style>
