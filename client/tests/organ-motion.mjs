import assert from 'node:assert/strict'
import { advanceOrgans } from '../src/rendering/organMotion.js'
let seed = 42
const random = () => (seed = seed*16807 % 2147483647)/2147483647
const organs = [{r:6},{r:6},{r:6}]
advanceOrgans(organs,20,18,0,random)
const before = structuredClone(organs)
advanceOrgans(organs,20,18,0,random)
assert.deepEqual(organs,before)
for (let i=0;i<3600;i++) {
  advanceOrgans(organs,20,18,1/60,random)
  for (const p of organs) assert(Math.hypot(Math.max(0,Math.abs(p.x)-20),p.y)+p.r <= 18.00001)
}
assert.notEqual(organs[0].x,before[0].x)
const end = {x:32,y:0,r:6,vx:2,vy:0,angle:0}
const side = {x:0,y:12,r:6,vx:0,vy:2,angle:0}
advanceOrgans([end,side],20,18,1/60,random)
assert(end.vx<0 && side.vy<0)
