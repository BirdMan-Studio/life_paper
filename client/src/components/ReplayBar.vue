<script setup>
import {ref,onBeforeUnmount,onMounted} from 'vue'
import {Play,Pause,StepBack,StepForward,X} from 'lucide-vue-next'
import { createHistoryCache, restoreMatter, replayMatter, supplementMatter } from '../rendering/replayMatter'
import {apiRequest, worldMatterApi} from '../api/http'
const props=defineProps({worldId:String, initialTick:{type:Number,default:0}})
const emit=defineEmits(['frame','close','playing','segment'])
const first=ref(0), last=ref(0), tick=ref(0), target=ref(0), speed=ref(1)
const missing=ref(false)
const playing=ref(false), error=ref(''), loading=ref(false)
const batchSize = 12
let matter, matterRequest
let historyCache
let timer, scene, ground, duration = 1000
let batch, pending, generation = 0, segment = null, run = 0

function cancelRequest() {
  generation++
  matterRequest?.abort()
  pending?.controller.abort()
  pending = null
  loading.value = false
}

function fetchBatch(start) {
  if (pending?.start === start) return pending.promise
  pending?.controller.abort()
  const controller = new AbortController()
  const path = '/worlds/' + props.worldId + '/replay/' + start + '?count=' + batchSize
  const promise = apiRequest(path, { signal: controller.signal }).then(({ data }) => {
    if (!data || data.frames) return data
    // Older servers return one frame even when count is specified.
    return { ...data, frames: [data], scenes: { [data.scene]: data.ground } }
  })
  pending = { start, controller, promise }
  return promise
}

function freeze() {
  run++
  clearTimeout(timer)
  if (segment?.interval) {
    const progress = Math.min(1, segment.progress + (performance.now() - segment.start) / segment.interval)
    segment = { ...segment, progress, interval: 0 }
    emit('segment', segment)
  }
}

function pause() {
  freeze()
  playing.value = false
  emit('playing', false)
}

async function schedule() {
  freeze()
  const token = run
  if (!playing.value || loading.value) return
  if (tick.value >= last.value) return pause()
  const end = batch?.frames.at(-1)?.tick
  if (end < last.value && end - tick.value <= batchSize / 2 && !pending) {
    // A failed prefetch is retried on demand, not reported during cached playback.
    fetchBatch(end + 1).catch(() => {
      if (pending?.start === end + 1 && !loading.value) pending = null
    })
  }
  // Wait for both endpoints before starting the clock at batch boundaries.
  const n = tick.value + 1
  let next = batch?.frames.find(frame => frame.tick === n)
  if (!next) {
    try {
      next = (await fetchBatch(n))?.frames[0]
    } catch {
      if (token !== run) return
      pending = null
    }
    if (token !== run) return
  }
  const progress = segment?.progress ?? 0
  const interval = duration / speed.value
  const continuous = !missing.value && next?.tick === n && !next.missing && next.scene === scene
  const nextMatter = continuous && next.matter ? replayMatter(next, matter) : null
  segment = { progress, interval, start: performance.now(), nextMatter,
    next: continuous ? next.organisms : [] }
  emit('segment', segment)
  timer = setTimeout(() => load(n), interval * (1 - progress))
}

function commitFrame(data, restored) {
  segment = null
  tick.value = target.value = data.tick
  missing.value = !!data.missing
  matter = restored
  emit('segment', null)
  emit('frame', { ground, organisms: data.organisms ?? [], matter })
}

let checkpoint
async function load(n) {
  const version = generation
  loading.value = true
  error.value = ''
  try {
    let data = batch?.frames.find(frame => frame.tick === n)
    if (!data) {
      const result = await fetchBatch(n)
      if (version !== generation) return
      pending = null
      if (!result) {
        error.value = '暂无 V2 录像，运行模拟至少一秒后再试'
        pause()
        return
      }
      batch = result
      first.value = batch.first
      last.value = batch.last
      data = batch.frames[0]
    }
    if (data.missing) return commitFrame(data, null)
    const controller = new AbortController()
    matterRequest = controller
    let restored
    const readFrames = async (from, count) => {
        const path = '/worlds/' + props.worldId + '/replay/' + from + '?count=' + count
        return (await apiRequest(path, { signal: controller.signal })).data?.frames
    }
    try {
      restored = await restoreMatter(data, matter, first.value, readFrames)
      if (version !== generation) return
    } catch {
      if (version !== generation) return
      restored = replayMatter(data, matter)
    }
    if (!data.matter || matter?.tick !== data.tick - 1 || (data.matter?.after != null && matter.cursor !== data.matter.after)) {
      historyCache ??= createHistoryCache(first.value)
      restored = await supplementMatter(restored,
        async (after, limit) => {
          const { data } = await worldMatterApi.history(props.worldId, after, limit, controller.signal)
          controller.signal.throwIfAborted()
          return data
        },
        async next => {
          if (next > last.value) return
          if (checkpoint?.tick === next) return checkpoint
          const frame = batch.frames.find(f => f.tick === next) ?? (await readFrames(next, 1))?.[0]
          if (frame?.tick === next && !controller.signal.aborted) checkpoint = frame
          return frame
        }, historyCache)
      if (version !== generation) return
    }
    if (scene !== data.scene) {
      scene = data.scene
      ground = batch.scenes[scene]
    }
    for (const item of data.organisms) {
      item.composition = batch.models[item.model_ref]
      for (const [id, state] of Object.entries(item.component_states)) {
        state.properties = item.composition.properties[id]
      }
    }
    duration = data.dt_ms
    commitFrame(data, restored)
  } catch (e) {
    if (version !== generation) return
    pending = null
    pause()
    error.value = '读取录像失败，请检查游戏服务器版本或连接'
  } finally {
    if (version === generation) {
      loading.value = false
      schedule()
    }
  }
}
function seek(n){
  pause()
  cancelRequest()
  missing.value=false
  target.value=Number(n)
  timer=setTimeout(()=>load(target.value),85)
}
function toggle(){
  if(playing.value)return pause()
  clearTimeout(timer)
  playing.value=true;emit('playing',true)
  if(target.value!==tick.value)load(target.value)
  else if(tick.value>=last.value)load(first.value)
  else schedule()
}
function clock(n){
  const seconds=Math.floor(n*duration/1000)
  return [Math.floor(seconds/3600),Math.floor(seconds/60)%60,seconds%60].map(v=>String(v).padStart(2,'0')).join(':')
}
onMounted(()=>load(props.initialTick))
onBeforeUnmount(()=>{run++;clearTimeout(timer);cancelRequest()})
</script>
<template>
  <div class="replay" aria-label="世界录像">
    <b>录像回放</b>
    <template v-if="last">
      <button title="上一秒" :disabled="target<=first" @click="seek(target-1)"><StepBack :size="15"/></button>
      <button :title="playing?'暂停回放':'播放'" :disabled="last===first" @click="toggle"><Pause v-if="playing" :size="17"/><Play v-else :size="17"/></button>
      <button title="下一秒" :disabled="target>=last" @click="seek(target+1)"><StepForward :size="15"/></button>
      <span>{{clock(target)}} / {{clock(last)}}</span>
      <input type="range" aria-label="录像时间轴" :min="first" :max="last" :value="target" @input="seek($event.target.value)"/>
      <span>Tick {{target}}</span>
      <span v-if="missing && !error" role="status">没有该帧</span>
      <select v-model.number="speed" aria-label="播放速度" @change="schedule()"><option v-for="s in [0.5,1,2,4]" :key="s" :value="s">{{s}}×</option></select>
    </template>
    <span v-if="error" role="alert">{{error}}</span><span v-else-if="!last">正在读取录像…</span>
    <button v-if="error" @click="load(target)">重试</button>
    <button class="exit" @click="emit('close')"><X :size="14"/>返回实时</button>
  </div>
</template>
<style scoped>
.replay{position:absolute;inset:auto 12px 12px;z-index:6;display:flex;align-items:center;gap:10px;padding:10px 14px;background:#0c1826f5;border:1px solid #385060;border-radius:10px;color:#dcebf4;font:12px system-ui;font-variant-numeric:tabular-nums;flex-wrap:wrap}
b{color:#76d8ce}button,select{display:flex;align-items:center;gap:5px;background:#1a3040;border:1px solid #304758;border-radius:6px;color:inherit;height:30px;padding:0 8px}button:hover{color:#76d8ce}button:disabled{opacity:.4}input{min-width:90px;flex:1;accent-color:#76d8ce;cursor:pointer}.exit{margin-left:auto}[role=alert]{color:#ffcf97}
</style>
