<script setup>
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'

const props = defineProps({ state: Object, route: String })
const emit = defineEmits(['navigate', 'finish'])
// The world poll returns fresh objects. Keep this run's script stable across polls.
const steps = props.state.steps
const index = ref(0)
const step = computed(() => steps[index.value])
const card = ref(null)
const focusStyle = ref({})
const cardStyle = ref({})
const found = ref(false)
const wrongPage = computed(() => !!step.value?.page && step.value.page !== props.route)
const missing = computed(() => !!step.value?.target && !found.value)
const masked = computed(() => step.value?.mask !== false && !missing.value && !wrongPage.value)
const locked = computed(() => masked.value && step.value?.mask?.blockInteraction !== false)
const clamp = (n, min, max) => Math.max(min, Math.min(n, max))
let anchor, frame

function advance() { index.value++ }
function navigate() { emit('navigate', step.value.page) }
watch([index, () => props.state.fired_events], () => {
  const events = props.state.fired_events || []
  let i = index.value
  while (steps[i]) {
    const { until, advance } = steps[i]
    if (!events.includes(until) && !(advance.type === 'event' && events.includes(advance.id))) break
    i++
  }
  if (i !== index.value) index.value = i
}, { immediate: true })

watch(step, current => {
  anchor = null
  found.value = false
  cardStyle.value = { visibility: 'hidden' }
  if (!current) emit('finish')
  if (current?.page && current.page !== props.route) navigate()
}, { immediate: true })

// Track transforms, modal transitions, scroll and replacement nodes without
// letting downloaded scripts supply selectors or executable callbacks.
function layout() {
  const s = step.value
  if (!s) return
  frame = requestAnimationFrame(layout)
  if (!card.value) return
  let node = null
  if (s.target && !wrongPage.value) {
    const matches = el => el.dataset.guide === s.target && el.getClientRects().length
    node = anchor?.isConnected && matches(anchor)
      ? anchor : Array.from(document.querySelectorAll('[data-guide]')).find(matches)
  }
  if (node !== anchor) {
    anchor = node
    node?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }
  const box = node?.getBoundingClientRect()
  const w = innerWidth, h = innerHeight
  found.value = !!(box?.width && box.height && box.right > 0 && box.bottom > 0 && box.left < w && box.top < h)
  const r = found.value ? box : null
  const pad = clamp(Number(s.highlight?.padding ?? 5) || 0, 0, 32)
  const opacity = clamp(Number(s.mask?.opacity ?? 0.64) || 0, 0, 1)
  const color = /^#[\da-f]{6}$/i.test(s.highlight?.color) ? s.highlight.color : '#69e0b3'
  const focus = {
    left: (r ? r.left - pad : 0) + 'px', top: (r ? r.top - pad : 0) + 'px',
    width: (r ? r.width + pad * 2 : 0) + 'px', height: (r ? r.height + pad * 2 : 0) + 'px',
    boxShadow: masked.value ? '0 0 0 150vmax rgba(0,6,15,' + opacity + ')' : 'none',
    outline: r && s.highlight !== false ? '2px solid ' + color : 'none'
  }
  const { offsetWidth: cw, offsetHeight: ch } = card.value
  let x = (w - cw) / 2, y = (h - ch) / 2
  if (r) {
    const gap = pad + 14
    const cx = r.left + (r.width - cw) / 2, cy = r.top + (r.height - ch) / 2
    const sides = {
      right: [r.right + gap, cy, w - r.right - gap - cw],
      left: [r.left - gap - cw, cy, r.left - gap - cw],
      bottom: [cx, r.bottom + gap, h - r.bottom - gap - ch],
      top: [cx, r.top - gap - ch, r.top - gap - ch]
    }
    const preferred = sides[s.placement]
    const best = preferred?.[2] >= 10 ? preferred : Object.values(sides).sort((a,b) => b[2] - a[2])[0]
    x = best[0]
    y = best[1]
  }
  if (Number.isFinite(s.position?.x)) x = s.position.x
  if (Number.isFinite(s.position?.y)) y = s.position.y
  const position = { left: clamp(x, 10, w - cw - 10) + 'px', top: clamp(y, 10, h - ch - 10) + 'px' }
  if (Object.keys(focus).some(k => focusStyle.value[k] !== focus[k])) focusStyle.value = focus
  if (position.left !== cardStyle.value.left || position.top !== cardStyle.value.top) cardStyle.value = position
}

function handle(event) {
  if (!step.value) return
  if (card.value?.contains(event.target)) {
    if (locked.value && event.key === 'Tab' && anchor && !anchor.disabled) {
      event.preventDefault()
      anchor.focus()
    }
    return
  }
  const inside = anchor?.contains(event.target)
  if (locked.value && (!inside || event.key === 'Escape' || event.key === 'Tab')) {
    if (event.key === 'Tab' || event.type === 'focusin') {
      card.value?.querySelector('button')?.focus()
    }
    event.preventDefault()
    event.stopImmediatePropagation()
    return
  }
  const action = step.value.advance
  if (!inside || action.type !== event.type) return
  if (action.value != null && String(action.value) !== event.target.value) return
  // Let the original control finish opening its dialog or updating v-model.
  const at = index.value
  queueMicrotask(() => { if (index.value === at) advance() })
}
const types = ['pointerdown','mousedown','click','dblclick','contextmenu','keydown','focusin','input','change']
onMounted(() => {
  types.forEach(type => window.addEventListener(type, handle, true))
  layout()
})
onBeforeUnmount(() => {
  cancelAnimationFrame(frame)
  types.forEach(type => window.removeEventListener(type, handle, true))
})
</script>

<template>
  <Teleport to="body">
    <div v-if="step" class="guide-layer">
      <div class="guide-focus" :style="focusStyle" aria-hidden="true"></div>
      <section ref="card" class="guide-card" :style="cardStyle" aria-label="教程任务" aria-live="polite">
        <header><span>实验引导 · {{ index + 1 }} / {{ steps.length }}</span>
          <button @click="index = steps.length">跳过引导</button>
        </header>
        <h3 v-if="step.title">{{ step.title }}</h3>
        <p>{{ step.text }}</p>
        <button v-if="wrongPage" class="guide-next" @click="navigate">返回引导页面</button>
        <small v-else-if="missing">等待目标出现，请打开对应界面。</small>
        <button v-else-if="step.advance.type === 'next'" class="guide-next" @click="advance">{{ index + 1 === steps.length ? '完成' : '下一步' }}</button>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.guide-layer { position:fixed; inset:0; z-index:2147483646; pointer-events:none; overflow:hidden }
.guide-focus,.guide-card { position:absolute; border-radius:12px }
.guide-card { pointer-events:auto; box-sizing:border-box; width:min(320px,calc(100vw - 20px)); max-height:calc(100vh - 20px); overflow:auto; background:#10232e; border:1px solid #38605f; padding:16px 18px; box-shadow:0 12px 40px #0006; color:#efffff; overflow-wrap:anywhere }
header { display:flex; align-items:center; justify-content:space-between; font-size:12px; color:#80eac2 }
h3 { margin:12px 0 0; font-size:17px }
p { line-height:1.7; font-size:14px; margin:10px 0; white-space:pre-line }
button { background:none; border:none; padding:4px; cursor:pointer; color:#b4cbd3; font-size:12px }
.guide-next { background:#83e6c0; color:#092622; padding:8px 16px; border-radius:7px; font-weight:700 }
small { color:#bbd3de }
</style>
