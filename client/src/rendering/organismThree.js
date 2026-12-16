import * as THREE from 'three'
import { SVGLoader } from 'three/addons/loaders/SVGLoader.js'

export function createOrganismMesh(parts) {
  const group = new THREE.Group()
  const hosts = new Map()
  group.userData.hosts = hosts
  group.userData.antennae = new Map()
  const loader = new SVGLoader()
  const layers = parts.flatMap(part => part.antennaMount ? [part] : [part, ...(part.details || []).map(detail => ({ ...part, d: detail.d, fill: detail.fill, fillOpacity: detail.opacity, stroke: "none" }))])
  for (const [index, part] of layers.entries()) {
    if (part.antennaMount) {
      // The parent already flips Y. Rotate about the mount and stretch only the shaft.
      const mount = part.antennaMount
      const shaft = new THREE.Mesh(new THREE.PlaneGeometry(1, 2).translate(.5, 0, 0),
        new THREE.MeshBasicMaterial({ color: 0x52877c, side: THREE.DoubleSide, transparent: true }))
      const tip = new THREE.Mesh(new THREE.CircleGeometry(2.5, 32),
        new THREE.MeshBasicMaterial({ color: 0x9edcc2, side: THREE.DoubleSide, transparent: true }))
      shaft.userData.partOrder = index * 2
      tip.userData.partOrder = index * 2 + 1
      group.add(shaft, tip)
      const arm = {
        state: mount.state,
        set(angle, length) {
          this.state = [angle, length]
          shaft.visible = tip.visible = length > 0
          const theta = (mount.normal + angle) * Math.PI / 180
          const size = length * mount.scale
          shaft.position.set(mount.x, mount.y, 0)
          shaft.rotation.z = theta
          shaft.scale.set(size, mount.scale, 1)
          tip.scale.setScalar(mount.scale)
          tip.position.set(mount.x + size * Math.cos(theta), mount.y + size * Math.sin(theta), 0)
        }
      }
      arm.set(...mount.state)
      group.userData.antennae.set(part.id, arm)
      continue
    }
    // Assign attributes through the DOM so catalog values cannot inject SVG markup.
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
    const path = document.createElementNS(svg.namespaceURI, 'path')
    for (const [name, value] of Object.entries({ d: part.d, transform: part.transform, fill: part.fill, stroke: part.stroke, 'stroke-width': part.strokeWidth })) path.setAttribute(name, value)
    svg.appendChild(path)
    const parsed = loader.parse(new XMLSerializer().serializeToString(svg))
    const add = (geometry, color, offset) => {
      const mesh = new THREE.Mesh(geometry, new THREE.MeshBasicMaterial({ color, side: THREE.DoubleSide, transparent: true, depthWrite: false, forceSinglePass: true, opacity: offset === 0 ? part.fillOpacity : 1 }))
      // SVGLoader bakes SVG transforms into geometry (game coordinates, Y down).
      // Clip even rotated or oversized organs to the actual host capsule.
      const clip = part.hostClip
      if (part.interior) {
        const { host, x, y } = part.interior
        if (!hosts.has(host)) hosts.set(host, { ...clip, organs: [] })
        const organs = hosts.get(host).organs
        let organ = organs.find(p => p.id === part.id)
        if (!organ) {
          organ = { id:part.id, originX:x, originY:y, r:0, meshes:[] }
          organs.push(organ)
        }
        organ.meshes.push(mesh)
        const vertices = geometry.attributes.position
        for (let i=0; i<vertices.count; i++) {
          organ.r = Math.max(organ.r, Math.hypot(vertices.getX(i)-x, vertices.getY(i)-y))
        }
      }
      if (clip) {
        mesh.material.onBeforeCompile = shader => {
          shader.uniforms.organOffset = { value: mesh.position }
          shader.uniforms.hostFrame = { value: new THREE.Vector4(clip.x, clip.y, Math.cos(clip.angle), Math.sin(clip.angle)) }
          shader.uniforms.hostSize = { value: new THREE.Vector2((clip.size.length_px - clip.size.width_px)/2, clip.size.width_px/2) }
          shader.vertexShader = "uniform vec3 organOffset; varying vec2 anatomyPoint;\n" + shader.vertexShader.replace("#include <begin_vertex>", "#include <begin_vertex>\nanatomyPoint = position.xy + organOffset.xy;")
          shader.fragmentShader = "varying vec2 anatomyPoint; uniform vec4 hostFrame; uniform vec2 hostSize;\n" + shader.fragmentShader.replace("#include <clipping_planes_fragment>", `#include <clipping_planes_fragment>
            vec2 d = anatomyPoint - hostFrame.xy;
            vec2 q = vec2(max(abs(dot(d, hostFrame.zw))-hostSize.x, 0.0), dot(d, vec2(-hostFrame.w,hostFrame.z)));
            if (dot(q,q) > hostSize.y*hostSize.y) discard;`)
        }
      }
      mesh.userData.partOrder = index * 2 + offset
      group.add(mesh)
    }
    for (const shapePath of parsed.paths) {
      const style = shapePath.userData.style
      if (part.fill !== 'none') for (const shape of SVGLoader.createShapes(shapePath)) add(new THREE.ShapeGeometry(shape, 48), part.fill, 0)
      if (part.stroke !== 'none' && part.strokeWidth > 0) for (const subPath of shapePath.subPaths) {
        const geometry = SVGLoader.pointsToStroke(subPath.getPoints(48), style)
        if (geometry) add(geometry, part.stroke, 1)
      }
    }
  }
  group.scale.y = -1
  return group
}
