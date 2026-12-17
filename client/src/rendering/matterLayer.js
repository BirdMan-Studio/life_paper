import { collectRings, ringProgress, ringTracks, sampleRing } from './ringMotion'
import * as THREE from 'three'
import { shallowReactive, watch } from 'vue'
import { worldMatterApi } from '../api/http'
import { mergeRegion } from './matter'

// An 88px square fits inside a radius-64 sync disk, including negative coordinates.
export function regionFor(x, y) {
  x = Math.round(x / 88) * 88
  y = Math.round(y / 88) * 88
  return { x, y, key: x + ':' + y }
}

export function useMatterLayer(props, tile, camera, group, render) {
  const regions = shallowReactive(new Map())
  const geometry = new THREE.PlaneGeometry(1, 1)
  const material = new THREE.ShaderMaterial({
    transparent: true, depthTest: false, depthWrite: false,
    vertexShader: `
      attribute float ringAlpha;
      varying float opacityFactor;
      varying vec2 point;
      varying vec3 tint;
      void main() {
        point = uv * 2. - 1.;
        tint = instanceColor;
        opacityFactor = ringAlpha;
        gl_Position = projectionMatrix * modelViewMatrix * instanceMatrix * vec4(position, 1.);
      }`,
    fragmentShader: `
      varying float opacityFactor;
      varying vec2 point;
      varying vec3 tint;
      void main() {
        float d = length(point);
        float px = max(fwidth(d), .001);
        float rim = 1. - smoothstep(0., 1.6 * px, abs(d - 1. + px));
        float alpha = (.09 + .16 * d*d + .65 * rim) * (1. - smoothstep(1. - px, 1., d));
        gl_FragColor = vec4(tint, alpha * opacityFactor);
        #include <colorspace_fragment>
      }`,
  })
  let mesh, opacity, dirty = false
  let tracks = new Map()
  const moving = []
  const matrix = new THREE.Matrix4(), color = new THREE.Color()

  function draw() {
    const now = performance.now()
    const current = collectRings(regions.values())
    if (props.replay) {
      const next = props.segment?.nextMatter
      tracks = ringTracks(current, next ? collectRings([next]) : current, props.segment)
    } else {
      const before = new Map()
      for (const [key, track] of tracks) {
        const ring = sampleRing(track, ringProgress(track.clock, now))
        if (ring.alpha > 0) before.set(key, ring)
      }
      const clock = props.running ? { start: now, interval: Math.min(750, props.liveInterval || 750), progress: 0 } : null
      tracks = ringTracks(before, current, clock, tracks)
    }
    if (!mesh || tracks.size > mesh.instanceMatrix.count) {
      if (mesh) { group.remove(mesh); mesh.dispose(); geometry.dispose() }
      mesh = new THREE.InstancedMesh(geometry, material, Math.max(16, tracks.size * 2))
      opacity = new THREE.InstancedBufferAttribute(new Float32Array(mesh.instanceMatrix.count), 1)
      geometry.setAttribute('ringAlpha', opacity)
      mesh.frustumCulled = false
      group.add(mesh)
    }
    mesh.count = tracks.size
    mesh.visible = mesh.count > 0
    moving.length = 0
    let index = 0
    for (const track of tracks.values()) {
      mesh.setColorAt(index, color.set(track.to.added ? 0xffbe54 : 0x50f6ed))
      if (track.clock) moving.push({ track, index })
      else writeRing(index, track.to)
      index++
    }
    if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true
    dirty = true
    render()
  }

  function writeRing(index, { x, y, size, alpha }) {
    mesh.setMatrixAt(index, matrix.makeScale(size,size,1).setPosition(x,-y,0))
    opacity.setX(index, alpha)
  }

  function update(now) {
    if (!mesh || !dirty) return false
    let active = false
    for (const { track, index } of moving) {
      const t = ringProgress(track.clock, now)
      if (t < 1 && track.clock?.interval) active = true
      writeRing(index, t === 1 ? track.to : sampleRing(track, t))
    }
    mesh.instanceMatrix.needsUpdate = true
    opacity.needsUpdate = true
    dirty = active
    return active
  }

  watch([() => props.showMatter, () => props.worldId, () => props.replay], ([visible, id, replay], _, cleanup) => {
    if (!visible || !id) return
    let stopped = false, timer, index = 0
    const refreshed = new Map()
    async function sync(area) {
      const old = regions.get(area.key)
      if (Date.now() - (refreshed.get(area.key) || 0) < 700) return
      try {
        const { data } = await worldMatterApi.sync(id, { ...area, radius_px: 64, since: old?.cursor })
        if (stopped) return
        regions.set(area.key, mergeRegion(old, data))
      } catch {
        if (stopped) return
        regions.set(area.key, null)
      }
      refreshed.set(area.key, Date.now())
      draw()
    }
    async function poll() {
      const focus = tile.value && regionFor(tile.value.x, tile.value.y)
      const areas = new Map()
      function include(x,y) {
        const area = regionFor(x,y)
        if (area.key !== focus?.key) areas.set(area.key, area)
      }
      include(camera.position.x, -camera.position.y)
      for (const item of props.organisms) {
        const { x,y } = item.motion || item.position || item
        if (Math.abs(x-camera.position.x) <= camera.right/camera.zoom &&
            Math.abs(y+camera.position.y) <= camera.top/camera.zoom) include(x,y)
        if (areas.size >= 12) break
      }
      for (const key of refreshed.keys()) {
        if (key !== focus?.key && !areas.has(key)) {
          refreshed.delete(key)
          regions.delete(key)
          draw()
        }
      }
      const jobs = focus ? [sync(focus)] : []
      if (areas.size && index % 3 === 0) jobs.push(sync([...areas.values()][(index / 3) % areas.size]))
      index++
      await Promise.all(jobs)
      if (!stopped) timer = setTimeout(poll, 150)
    }
    const stopPlayback = replay && watch([() => props.replayMatter, () => props.segment], ([snapshot]) => {
      regions.set('replay', snapshot)
      draw()
    }, { immediate: true })
    cleanup(() => {
      if (stopPlayback) stopPlayback()
      stopped = true
      clearTimeout(timer)
      regions.clear()
      tracks.clear()
      moving.length = 0
      if (mesh) { group.remove(mesh); mesh.dispose(); mesh = null }
      geometry.dispose()
      material.dispose()
    })
    if (!replay) poll()
  }, { immediate: true })
  return { regions, update }
}
