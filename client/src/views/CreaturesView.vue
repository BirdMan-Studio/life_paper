<script setup>
import { computed, nextTick, ref, watch } from 'vue'
import { X, Minus, Plus, Scan, CheckCircle2, LockKeyhole, Sparkles } from 'lucide-vue-next'
import { propertyRows } from '../components/propertyRows.js'
import { useI18n } from '../i18n'

const props = defineProps({
  components: Array, tree: Array, loading: Boolean,
  wallet: Object, unlockAction: Function,
})
const { t, locale } = useI18n()
const label = (zh, en) => locale.value === 'zh_CN' ? zh : en
const selected = ref('')
const busy = ref(false)
const confirming = ref(false)
const packs = computed(() => {
  const catalog = new Map(props.components.map(c => [c.id, c]))
  return props.tree.map(p => ({
    ...p,
    name: label(p.name, p.name_en || p.name),
    description: label(p.description, p.description_en || p.description),
    items: p.components.map(id => catalog.get(id)).filter(Boolean),
    left: 24 + p.x * 244,
    top: 24 + p.y * 120,
  }))
})
const viewport = ref(null)
const width = ref(0)
const height = ref(0)
const narrow = computed(() => width.value < 700)
const pan = ref({ x: 0, y: 0 })
const zoom = ref(null)
const dragging = ref(null)
const size = computed(() => ({
  w: Math.max(...packs.value.map(p => p.left + 196)),
  h: Math.max(...packs.value.map(p => p.top + 140)),
}))
const usable = computed(() => width.value - (narrow.value ? 0 : 336))
const scale = computed(() => zoom.value ?? Math.min(1, usable.value / size.value.w, height.value / size.value.h))
const origin = computed(() => ({
  x: usable.value / 2 + pan.value.x,
  y: height.value / 2 + pan.value.y,
}))
const bounds = computed(() => ({
  width: size.value.w + 'px',
  height: size.value.h + 'px',
  transform: `translate(${origin.value.x}px, ${origin.value.y}px) translate(-50%, -50%) scale(${scale.value})`,
}))
watch(viewport, (el, _, cleanup) => {
  if (!el) return
  const observer = new ResizeObserver(([{ contentRect: rect }]) => {
    if (width.value !== rect.width || height.value !== rect.height) {
      width.value = rect.width
      height.value = rect.height
      resetView()
    }
  })
  observer.observe(el)
  cleanup(() => observer.disconnect())
})
function resetView() {
  zoom.value = null
  pan.value = { x: 0, y: 0 }
  dragging.value = null
}
// Clamp against individual cards, not the tree rectangle: branches can leave empty corners.
function limitPan(pos, scaleFactor) {
  const visibleWidth = selected.value ? width.value - 336 : width.value
  if (visibleWidth <= 0 || !height.value || !packs.value.length) return pos
  const insetX = Math.min(visibleWidth / 2, 52 * scaleFactor)
  const insetY = Math.min(height.value / 2, 35 * scaleFactor)
  let nearest = pos
  let distance = Infinity
  for (const pack of packs.value) {
    const cx = usable.value / 2 + pos.x + (pack.left + 86 - size.value.w / 2) * scaleFactor
    const cy = height.value / 2 + pos.y + (pack.top + 58 - size.value.h / 2) * scaleFactor
    const dx = Math.max(insetX, Math.min(cx, visibleWidth - insetX)) - cx
    const dy = Math.max(insetY, Math.min(cy, height.value - insetY)) - cy
    const cost = dx * dx + dy * dy
    if (!cost) return pos
    if (cost < distance) {
      nearest = { x: pos.x + dx, y: pos.y + dy }
      distance = cost
    }
  }
  return nearest
}
watch([selected, packs, width, height, scale], () => {
  pan.value = limitPan(pan.value, scale.value)
})
function zoomBy(factor, event) {
  const rect = viewport.value.getBoundingClientRect()
  const x = event ? event.clientX - rect.left : usable.value / 2
  const y = event ? event.clientY - rect.top : height.value / 2
  const next = Math.min(2, Math.max(0.15, scale.value * factor))
  const delta = 1 - next / scale.value
  pan.value = limitPan({
    x: pan.value.x + (x - origin.value.x) * delta,
    y: pan.value.y + (y - origin.value.y) * delta,
  }, next)
  zoom.value = next
}
function startDrag(e) {
  if (e.button !== 0 || dragging.value || e.target.closest('button')) return
  e.currentTarget.setPointerCapture(e.pointerId)
  dragging.value = { id: e.pointerId, x: e.clientX, y: e.clientY }
}
function move(e) {
  const d = dragging.value
  if (d?.id !== e.pointerId) return
  pan.value = limitPan({
    x: pan.value.x + e.clientX - d.x,
    y: pan.value.y + e.clientY - d.y,
  }, scale.value)
  d.x = e.clientX
  d.y = e.clientY
}
function endDrag(e) {
  if (dragging.value?.id === e.pointerId) dragging.value = null
}
const edges = computed(() => packs.value.flatMap(to => to.requires.map(id => {
  const from = packs.value.find(p => p.id === id)
  const x = from.left + 172
  const mid = (x + to.left) / 2
  return { id: JSON.stringify([id, to.id]), owned: from.owned,
    path: `M${x} ${from.top + 58} H${mid} V${to.top + 58} H${to.left}` }
})))
const active = computed(() => packs.value.find(p => p.id === selected.value))
const costs = computed(() => active.value.unlock.methods.filter(m => ['energy_coins', 'gold_coins', 'achievement'].includes(m.type)).map(m => {
  if (m.type === 'energy_coins') return t('creatures.energyCost', { amount: m.amount })
  if (m.type === 'gold_coins') return t('creatures.goldCost', { amount: m.amount })
  return t('creatures.achievement', { id: m.achievement_id })
}).join(' / '))
const hovered = ref(null)
const tooltip = ref(null)
const tipStyle = ref({})
const attributes = computed(() => {
  const c = hovered.value
  if (!c) return []
  const rows = propertyRows(c.properties || {})
  for (const [category, count] of Object.entries(c.slots?.counts || {})) {
    if (count > 0) rows.push({ label: 'models.category.' + category, value: '× ' + count })
  }
  return rows
})
async function showProperties(event, component) {
  const rect = event.currentTarget.getBoundingClientRect()
  hovered.value = component
  await nextTick()
  if (!tooltip.value) return
  const { offsetWidth: w, offsetHeight: h } = tooltip.value
  const left = rect.left >= w + 20 ? rect.left - w - 12 : rect.right + 12
  const top = rect.top + (rect.height - h) / 2
  tipStyle.value = {
    left: Math.max(8, Math.min(left, window.innerWidth - w - 8)) + 'px',
    top: Math.max(8, Math.min(top, window.innerHeight - h - 8)) + 'px',
  }
}
function hideProperties() { hovered.value = null }
watch(active, hideProperties)
watch(hovered, (item, _, cleanup) => {
  if (!item) return
  window.addEventListener('scroll', hideProperties, true)
  window.addEventListener('resize', hideProperties)
  cleanup(() => {
    window.removeEventListener('scroll', hideProperties, true)
    window.removeEventListener('resize', hideProperties)
  })
})
function closeDetails() {
  hideProperties()
  choose('')
}
function choose(id) {
  selected.value = id
  confirming.value = false
}
async function unlock() {
  if (busy.value) return
  busy.value = true
  try { await props.unlockAction(active.value.id, confirming.value) }
  finally { busy.value = false; confirming.value = false }
}
</script>

<template>
  <section class="content" data-guide="creatures.tree" @keydown.esc="closeDetails">
    <div class="page-intro">
      <div>
        <span class="eyebrow cyan-text">{{ t('nav.creatures') }}</span>
        <h2>{{ label('组件科技树', 'Component tech tree') }}</h2>
        <p>{{ label('选择组件包查看详情。完成任务免费领取，或花费货币提前解锁。', 'Select a pack. Complete its task for free or pay to unlock early.') }}</p>
      </div>
      <span v-if="wallet" class="count-badge">{{ t('creatures.energyCost', { amount: wallet.energy_coins }) }}</span>
    </div>
    <div v-if="loading && !packs.length" class="empty-state">{{ t('creatures.loading') }}</div>
    <div v-else-if="!packs.length" class="empty-state">{{ label('科技树加载失败，请检查服务器连接。', 'Tech tree unavailable. Check the server connection.') }}</div>
    <div v-else class="research">
      <div class="toolbar">
        <b>{{ label('研究进度', 'Research progress') }}</b>
        <span class="count-badge">{{ packs.filter(p => p.owned).length }} / {{ packs.length }}</span>
        <span class="hint">{{ label('拖动画布平移 · 滚轮缩放', 'Drag to pan · Scroll to zoom') }}</span>
        <div class="tools">
          <button :title="label('缩小', 'Zoom out')" @click="zoomBy(0.8)"><Minus :size="16" /></button>
          <output>{{ Math.round(scale * 100) }}%</output>
          <button :title="label('放大', 'Zoom in')" @click="zoomBy(1.25)"><Plus :size="16" /></button>
          <button :title="label('重置布局', 'Reset layout')" @click="resetView"><Scan :size="16" /></button>
        </div>
      </div>
      <div class="stage" @pointermove="move" @lostpointercapture="endDrag">
        <div ref="viewport" class="viewport" :class="{ moving: !!dragging }"
          @pointerdown="startDrag($event)" @wheel.prevent="zoomBy($event.deltaY < 0 ? 1.12 : 1 / 1.12, $event)">
          <div class="tree" :style="bounds">
            <svg width="100%" height="100%" aria-hidden="true">
              <path v-for="edge in edges" :key="edge.id" :d="edge.path"
                :stroke="edge.owned ? '#487783' : '#344354'" stroke-width="2" fill="none" />
            </svg>
            <button v-for="pack in packs" :key="pack.id" class="node"
              :style="{ left: pack.left + 'px', top: pack.top + 'px' }"
              :class="{ owned: pack.owned }" :aria-pressed="active?.id === pack.id" @click="choose(pack.id)">
              <span aria-hidden="true">{{ pack.icon }}</span>
              <b>{{ pack.name }}</b>
              <small>
                <component :is="pack.owned ? CheckCircle2 : pack.available && pack.task?.ready ? Sparkles : LockKeyhole" :size="13" />
                {{ pack.owned ? label('已解锁', 'Unlocked') : pack.available && pack.task?.ready ? label('可领取', 'Ready') : label('待解锁', 'Locked') }}
                · {{ pack.components.length }} {{ t('models.components') }}
              </small>
            </button>
          </div>
        </div>
        <Transition name="drawer">
          <aside v-if="active" class="inspector" :aria-label="active.name">
            <header class="drawer-header">
              <h3>{{ active.name }}</h3>
              <span class="count-badge">{{ active.components.length }} {{ t('models.components') }}</span>
              <button class="close" :aria-label="label('关闭详情', 'Close details')" @click="closeDetails"><X :size="18" /></button>
            </header>
            <div :key="active.id" class="details">
              <div class="task">
                <span>{{ active.description }}</span>
                <span v-if="active.requires.length">{{ label('前置组件包', 'Requires') }} ·
                  {{ packs.filter(p => active.requires.includes(p.id)).map(p => p.name).join(' / ') }}
                </span>
              </div>
              <div v-for="c in active.items" :key="c.id" class="component-row" tabindex="0"
                :aria-describedby="hovered?.id === c.id ? 'lab-properties' : undefined"
                @mouseenter="showProperties($event, c)" @mouseleave="hideProperties"
                @focus="showProperties($event, c)" @blur="hideProperties" @keydown.esc="hideProperties">
                <span class="component-glyph"><Sparkles :size="15" /></span>
                <div>
                  <b>{{ c.name }}</b>
                  <small>{{ t('models.category.' + c.category) }}
                    <template v-if="c.category === 'body' && c.slots?.counts">
                      · {{ t('models.category.external_organ') }} ×{{ c.slots.counts.external_organ }}
                      · {{ t('models.category.internal_organ') }} ×{{ c.slots.counts.internal_organ }}
                    </template>
                  </small>
                </div>
              </div>
              <div v-if="!active.owned" class="task">
                <template v-if="active.task">
                  <b>{{ label(active.task.name, active.task.name_en || active.task.name) }}</b>
                  <progress :value="active.task.progress" :max="active.task.goal" />
                  <span>{{ active.task.progress }} / {{ active.task.goal }}</span>
                </template>
                <span v-if="!active.available">{{ label('请先解锁前置组件包', 'Unlock prerequisite packs first') }}</span>
                <button v-else-if="active.task?.ready" class="primary-btn" :disabled="busy" @click="unlock">{{ label('免费领取', 'Claim free') }}</button>
                <template v-else-if="costs">
                  <button v-if="!confirming" class="ghost-btn" :disabled="busy" @click="confirming = true">{{ t('creatures.unlock') }} · {{ costs }}</button>
                  <template v-else>
                    <button class="primary-btn" :disabled="busy" @click="unlock">{{ label('确认解锁', 'Confirm') }} · {{ costs }}</button>
                    <button class="ghost-btn" :disabled="busy" @click="confirming = false">{{ label('取消', 'Cancel') }}</button>
                  </template>
                </template>
              </div>
            </div>
          </aside>
        </Transition>
      </div>
    </div>
    <Teleport to="body">
      <div v-if="hovered" id="lab-properties" ref="tooltip" role="tooltip" :style="tipStyle">
        <strong>{{ hovered.name }}</strong>
        <small>{{ t('models.category.' + hovered.category) }} · {{ hovered.id }}</small>
        <div v-for="row in attributes" :key="row.label" class="stat">
          <span>{{ t(row.label) }}</span><b>{{ row.value }}</b>
        </div>
      </div>
    </Teleport>
  </section>
</template>

<style scoped>
.content { padding-block:24px; container-type:inline-size }
.page-intro { margin-bottom:20px }
.research { border:1px solid var(--line); background:#0c1521; overflow:hidden }
.toolbar,.tools,.drawer-header { display:flex; align-items:center; gap:12px }
.toolbar { height:54px; padding:0 16px; background:#121e2d; border-bottom:1px solid var(--line); font-size:13px }
.hint,output { color:var(--muted); font-size:11px }
.tools { margin-left:auto; gap:4px }
.tools button { display:grid; place-items:center; width:32px; height:32px; color:#aac0d4; background:transparent; border:1px solid transparent }
.tools button:hover { color:var(--cyan); border-color:var(--line) }
output { min-width:44px; text-align:center; font-variant-numeric:tabular-nums }
.stage { position:relative; overflow:clip; height:clamp(420px,calc(100dvh - 310px),900px) }
.viewport { position:relative; width:100%; height:100%; overflow:clip; touch-action:none; cursor:grab; user-select:none;
  background:radial-gradient(#263749 1px, transparent 1px) 0 0 / 18px 18px, radial-gradient(ellipse at 30% 45%,#102737,transparent 68%) }
.viewport.moving { cursor:grabbing }
.tree { position:absolute; top:0; left:0; transform-origin:center }
.inspector { position:absolute; right:0; top:0; width:min(336px,100%); height:100%; box-sizing:border-box;
  display:flex; flex-direction:column; background:#111e2d; border:1px solid #304456; box-shadow:0 12px 36px #03081155; overflow:hidden }
.drawer-header { flex:none; height:54px; padding:0 16px; background:#172738; color:var(--muted) }
.drawer-header h3 { font-size:15px; color:#e3edf5; flex:1; overflow:hidden; text-overflow:ellipsis; white-space:nowrap }
.details { flex:1; min-height:0; overflow-y:auto; overscroll-behavior:contain; scrollbar-gutter:stable; scrollbar-color:#395369 transparent; overflow-wrap:anywhere }
#lab-properties { position:fixed; z-index:1500; pointer-events:none; width:min(276px,calc(100vw - 16px));
  box-sizing:border-box; padding:16px; background:#101e2e; border:1px solid #396475;
  box-shadow:0 12px 32px #02091399; color:#e3edf5; font-size:13px }
#lab-properties small { display:block; margin:5px 0 10px; padding-bottom:10px; border-bottom:1px solid #304456; color:#96adbf }
.stat { display:flex; justify-content:space-between; gap:8px; font-size:12px; line-height:1.9; color:#a7bdcf }
.stat b { color:#59d9e6; font-variant-numeric:tabular-nums }
.details .component-row:hover,.details .component-row:focus-visible { background:#59d9e611; box-shadow:inset 2px 0 #59d9e6 }
.details .component-row { cursor:help; padding:12px 16px }
.details .component-row small { color:#91a8bc }
.node { position:absolute; box-sizing:border-box; height:116px; width:172px; display:grid; gap:9px; text-align:left; padding:14px; background:#142032; border:1px solid #42536a; color:#afbdcd }
.node b { color:#e3edf5; font-size:14px }
.node small { display:flex; align-items:center; gap:5px; font-size:11px }
.node.owned { color:var(--cyan); background:#102e38 }
.node:hover,.node[aria-pressed=true] { border-color:var(--cyan); box-shadow:0 0 18px #59d9e622 }
.task { display:grid; gap:10px; padding:16px; line-height:1.6; font-size:12px; border-top:1px solid var(--line) }
.task span { color:var(--muted) }
.task progress { width:100%; height:6px; accent-color:var(--cyan) }
.task button { justify-content:center; width:100% }
.drawer-enter-active,.drawer-leave-active { transition:transform 220ms ease-out,opacity 180ms ease }
.drawer-enter-from,.drawer-leave-to { transform:translateX(100%); opacity:0 }
.drawer-leave-active { pointer-events:none }
.close { display:grid; place-items:center; width:30px; height:30px; border:0; background:transparent; color:inherit }
.close:hover,.close:focus-visible { color:var(--cyan); background:#59d9e611 }
@media (prefers-reduced-motion: reduce) {
  .drawer-enter-active,.drawer-leave-active { transition:none }
}
@container (max-width:699px) {
  .hint { display:none }
  .toolbar { padding:0 8px; gap:6px }
}
</style>
