<script setup>
import { computed, ref } from 'vue'
import { ArrowRight, HardDrive, Pencil, Plus, RefreshCw, Search } from 'lucide-vue-next'
const props = defineProps({ worlds: Array, busy: Boolean })
defineEmits(['create','refresh','open','edit'])
const query = ref('')
const matches = computed(() => (props.worlds || []).filter(w => w.name.toLowerCase().includes(query.value.trim().toLowerCase())))
// Decorative contour plates, stable for each save, not geographic previews.
const palettes = [
  ['#264d58','#386b70','#689788','#97b48c','#c3c996'],
  ['#273d56','#466580','#6d9097','#9eb6ad','#d5d7b7'],
  ['#39464b','#666853','#99905e','#c0ad72','#e4cd97'],
  ['#253f49','#3a615f','#578570','#85aa81','#bcd299'],
]
function plate(id) {
  let seed = 17
  for (const ch of id) seed = (Math.imul(seed,31)+ch.charCodeAt(0))>>>0
  const colors = palettes[seed%palettes.length]
  const path = []
  for(let i=0;i<32;i++){
    const a=i*Math.PI/16
    const r=1+.17*Math.sin(3*a+seed%13)+.12*Math.cos(5*a+seed%17)+.06*Math.sin(8*a)
    path.push([Math.round(165*r*Math.cos(a)), Math.round(92*r*Math.sin(a))])
  }
  const mid = (a,b) => [(a[0]+b[0])/2,(a[1]+b[1])/2].join(' ')
  const d='M '+mid(path[31],path[0])+path.map((p,i)=>' Q '+p.join(' ')+' '+mid(p,path[(i+1)%32])).join('')+' Z'
  return { colors, d, transform:'translate('+(80+seed%218)+' '+(22+seed%65)+') rotate('+(seed%70-35)+')' }
}
const cards = computed(()=>matches.value.map(world=>({world,...plate(world.id)})))
</script>
<template>
  <section class="saves">
    <header>
      <h2>单人世界</h2><span class="count">{{ worlds?.length || 0 }}</span>
      <button class="refresh" aria-label="刷新世界列表" title="刷新世界列表" @click="$emit('refresh')"><RefreshCw :size="16"/></button>
      <button class="create" title="新建本地世界" :disabled="busy" @click="$emit('create')"><Plus :size="17"/>新建单人世界</button>
    </header>
    <div v-if="worlds?.length" class="tools">
      <span><HardDrive :size="15"/>本机存档</span>
      <label><Search :size="15"/><input v-model="query" type="search" placeholder="搜索世界名称" aria-label="搜索世界名称"/></label>
    </div>
    <div class="grid">
      <article v-for="{world,colors,d,transform} in cards" :key="world.id">
        <button class="world-list-item" :aria-label="'进入世界：'+world.name" @click="$emit('open',world)">
          <svg class="art" viewBox="0 0 360 104" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
            <rect width="360" height="104" :fill="colors[0]"/>
            <g :transform="transform">
              <path v-for="(k,i) in [1.36,1.15,1,.94,.71,.47,.27]" :key="k" :d="d" :transform="'scale('+k+')'" :fill="i<2?'none':colors[[0,0,1,2,3,4,4][i]]" stroke="#f4f6cf" :stroke-opacity="i===3?.57:.22" vector-effect="non-scaling-stroke"/>
            </g>
          </svg>
          <span class="status" :class="{active:world.status==='active'}"><i/>{{world.status==='active'?'运行中':'已暂停'}}</span>
          <strong :title="world.name">{{world.name}}</strong>
          <span class="enter">进入世界 <ArrowRight :size="15"/></span>
        </button>
        <button class="edit" :aria-label="'编辑世界：'+world.name" @click="$emit('edit',world)"><Pencil :size="14"/>编辑</button>
      </article>
    </div>
    <div v-if="!cards.length" class="empty">
      <HardDrive :size="34"/>
      <h3>{{worlds?.length?'没有匹配的世界':'暂无单人存档'}}</h3>
      <button v-if="worlds?.length" @click="query=''">清除搜索</button>
      <p v-else>点击「新建单人世界」，创建第一个本地存档。</p>
    </div>
  </section>
</template>
<style scoped>
.saves{max-width:1240px;margin:26px auto;color:#deebf3}
header,.tools,.tools span,label,button,.status,.enter{display:flex;align-items:center;gap:8px}
header{gap:12px;border-bottom:1px solid var(--line);padding-bottom:22px;flex-wrap:wrap}
h2{font-size:26px;letter-spacing:.02em}.count{color:#93abba;font:14px monospace;background:#192634;padding:4px 9px;border-radius:6px}
button,label{border:1px solid var(--line);background:#111d2a;color:#a1b6c7;border-radius:8px;font-size:13px;padding:0 14px;height:38px}
button:hover{color:var(--cyan);border-color:#52939c}.refresh{margin-left:auto;padding:0 11px}.create,.create:hover{background:#78dfce;color:#082929;font-weight:600}.create:hover{background:#9debdc}
.tools{justify-content:space-between;margin:20px 0;color:#92a9b9;font-size:13px}
label{height:34px;max-width:58%}label:focus-within{border-color:var(--cyan)}input{background:none;outline:none;border:0;color:#dae8ee;width:180px;min-width:0}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,300px),1fr));gap:18px}
article{position:relative;border-radius:13px;overflow:hidden;border:1px solid #27394a;background:#101c29}
article:hover,article:focus-within{border-color:#4e8589}
.saves .world-list-item{display:block;position:relative;background:none;border:none;border-radius:0;text-align:left;width:100%;height:auto;padding:0;color:#ebf3f7}
.art{display:block;width:100%;height:112px}
.status{position:absolute;top:12px;left:12px;background:#081822dc;padding:5px 9px;border-radius:20px;font-size:11px;color:#e0ebee}
.status i{height:6px;width:6px;background:#adbfcb;border-radius:50%}.active i{background:#a4ed9a}
strong{display:block;padding:17px 18px;font-size:17px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.enter{border-top:1px solid var(--line);height:46px;margin:0 18px;color:#79dacc;font-size:13px}
.edit{position:absolute;bottom:7px;right:8px;background:#101c29;height:32px;border:0;padding:0 10px}.edit:hover{background:#213447}
.empty{text-align:center;padding:80px 12px;color:#849dad;font-size:13px}.empty h3{margin:14px;color:#d5e4ee}.empty button{margin:auto}
</style>
