// Geometry uses game pixels, with X right and Y down, in both views.
export function capsulePoint(body, perimeterPpm) {
  const radius = body.size.width_px / 2
  const straight = Math.max(0, body.size.length_px - body.size.width_px)
  const perimeter = 2 * straight + 2 * Math.PI * radius
  let distance = ((perimeterPpm % 1_000_000 + 1_000_000) % 1_000_000) / 1_000_000 * perimeter
  let x, y, angle
  if (distance <= straight) { x = -straight / 2 + distance; y = -radius; angle = -90 }
  else if ((distance -= straight) <= Math.PI * radius) {
    angle = -90 + distance / radius * 180 / Math.PI
    x = straight / 2 + Math.cos(angle * Math.PI / 180) * radius
    y = Math.sin(angle * Math.PI / 180) * radius
  } else if ((distance -= Math.PI * radius) <= straight) { x = straight / 2 - distance; y = radius; angle = 90 }
  else {
    distance -= straight
    angle = 90 + distance / radius * 180 / Math.PI
    x = -straight / 2 + Math.cos(angle * Math.PI / 180) * radius
    y = Math.sin(angle * Math.PI / 180) * radius
  }
  const rotation = (body.rotationMdeg || 0) / 1000
  const radians = rotation * Math.PI / 180
  return { x: body.x + x * Math.cos(radians) - y * Math.sin(radians), y: body.y + x * Math.sin(radians) + y * Math.cos(radians), angle: angle + rotation }
}

export function interiorPosition(body, index) {
  return { x: body.x - 12 + (index % 3) * 12, y: body.y + (Math.floor(index / 3) % 2) * 11 - 5.5 }
}

export function externalPath(node, body, offset = 0) {
  if (!body) return `M ${node.x - node.size.length_px / 2} ${node.y} h ${node.size.length_px}`
  const perimeter = 2 * Math.max(0, body.size.length_px - body.size.width_px) + Math.PI * body.size.width_px
  if (!perimeter) return ''
  const wrap = node.model.assembly === 'wrap'
  const anchor = wrap ? 0 : node.anchorPpm ?? 0
  const center = wrap ? body : capsulePoint(body, anchor)
  const span = wrap ? perimeter : node.size.length_px
  const steps = Math.max(8, Math.ceil(span / (node.displayScale || 1)))
  const points = Array.from({ length: steps + 1 }, (_, index) => {
    const distance = wrap ? index / steps * span : (index / steps - 0.5) * span
    const point = capsulePoint(body, anchor + distance / perimeter * 1_000_000)
    const radians = point.angle * Math.PI / 180
    return `${point.x + node.x - center.x + Math.cos(radians) * offset} ${point.y + node.y - center.y + Math.sin(radians) * offset}`
  })
  return `M ${points.join(' L ')}${wrap ? ' Z' : ''}`
}

export function solidPath(node) {
  const width = node.size.length_px
  const height = node.size.width_px
  if (node.model.geometry === 'ellipse') return `M ${-width / 2} 0 A ${width / 2} ${height / 2} 0 1 0 ${width / 2} 0 A ${width / 2} ${height / 2} 0 1 0 ${-width / 2} 0 Z`
  const radius = node.model.geometry === 'rectangle' ? Math.min(2, width / 2, height / 2) : Math.min(width, height) / 2
  const x = width / 2, y = height / 2, r = radius
  return `M ${-x + r} ${-y} H ${x - r} A ${r} ${r} 0 0 1 ${x} ${-y + r} V ${y - r} A ${r} ${r} 0 0 1 ${x - r} ${y} H ${-x + r} A ${r} ${r} 0 0 1 ${-x} ${y - r} V ${-y + r} A ${r} ${r} 0 0 1 ${-x + r} ${-y} Z`
}

export function atlasInk(color) {
  if (!/^#[0-9a-f]{6}$/i.test(color || "")) return color
  const rgb = [1,3,5].map(i => parseInt(color.slice(i,i+2),16))
  const light = rgb[0]*0.213 + rgb[1]*0.715 + rgb[2]*0.072
  // Retain the species hue, softened with the same sage/paper bias as terrain.
  return "#" + rgb.map((c,i) => Math.round(c*0.65 + light*0.19 + [161,172,143][i]*0.16).toString(16).padStart(2,"0")).join("")
}

export function grooveOffset(model, id) {
  const art = model.appearance || {}
  return -(surfaceWidth(model,id) / 2 + (art.protrusion_px || 0))
}

// Hand-drawn plates in a 20 × 20 local coordinate system. Closed paths work
// identically in SVG previews and the triangulated world renderer.
function disc(x,y,r) {
  const k = r * 0.552285
  return `M ${x+r} ${y} C ${x+r} ${y+k} ${x+k} ${y+r} ${x} ${y+r} C ${x-k} ${y+r} ${x-r} ${y+k} ${x-r} ${y} C ${x-r} ${y-k} ${x-k} ${y-r} ${x} ${y-r} C ${x+k} ${y-r} ${x+r} ${y-k} ${x+r} ${y} Z`
}
const plates = {
  // One silhouette and one functional mark per organ, legible at game scale.
  reaction_structure_1: {
    shell: 'M -5 -8 L 5 -8 L 9 0 L 5 8 L -5 8 L -9 0 Z',
    colors: ['#735b47','#ae9070'],
    layers: [['#efd39d','M 2 -6 L -4 1 L -1 1 L -2 6 L 4 -1 L 1 -1 Z']],
  },
  sensor_group_1: {
    shell: disc(0, 0, 8),
    colors: ['#506578','#90a8b5'],
    layers: [['#bbd1cf',[disc(0,-3,1.6), disc(-2.8,2,1.6), disc(2.8,2,1.6)].join(' ')]],
  },
  gas_chamber_1: {
    shell: 'M -8 -1 C -8 -10 8 -10 8 -1 Q 8 5 2 6 L 2 8 L -2 8 L -2 6 Q -8 5 -8 -1 Z',
    colors: ['#537873','#92b3a4'],
    layers: [['#c4d6bd','M -5 0 Q -6 -5 0 -5 Q -3 -4 -4 0 Z']],
  },
}
function scaledPath(d, size) {
  let axis = 0
  return d.replace(/-?\d+(?:\.\d+)?/g, n => Number(n) * (axis++ % 2 ? size.width_px : size.length_px) / 20)
}
export function surfaceWidth(model, id) {
  const width = model.appearance?.stroke_width_px ?? 1
  return ["jet_organ_1","absorption_organ_1"].includes(id) ? Math.max(width, 4.5) : width
}

export function surfaceMarks(node, body) {
  const id = node.componentId
  if (id === 'antenna_organ_1') {
    const scale = node.displayScale || 1
    const [offset, length] = node.antenna || [0, 2]
    if (length <= 0) return []
    const normal = body ? capsulePoint(body, node.anchorPpm ?? 0).angle : -90
    const theta = (normal + offset) * Math.PI / 180
    const point = (u,v) => [node.x + scale*(u*Math.cos(theta)-v*Math.sin(theta)),
      node.y + scale*(u*Math.sin(theta)+v*Math.cos(theta))].join(' ')
    const ring = Array.from({length:32}, (_,i) => {
      const a = i*Math.PI/16
      return point(length+2.5*Math.cos(a), 2.5*Math.sin(a))
    })
    return [
      {fill:'#52877c', opacity:1, d:'M '+[point(0,-1),point(length,-1),point(length,1),point(0,1)].join(' L ')+' Z'},
      {fill:'#9edcc2', opacity:1, d:'M '+ring.join(' L ')+' Z'}
    ]
  }
  if (node.model.assembly !== "surface" || !["photosensor_organ_1","jet_organ_1","absorption_organ_1"].includes(id)) return []
  const scale = node.displayScale || 1
  const width = surfaceWidth(node.model,id)*scale
  const half = node.size.length_px/2
  const anchor = node.anchorPpm ?? 0
  const center = body && capsulePoint(body,anchor)
  const perimeter = body && (2*(body.size.length_px-body.size.width_px)+Math.PI*body.size.width_px)
  // u follows the membrane; v is positive towards the environment.
  function point(u,v) {
    if (!body) return [node.x+u,node.y-v].join(" ")
    const p = capsulePoint(body,anchor+u/perimeter*1e6)
    const angle = p.angle*Math.PI/180
    const depth = grooveOffset(node.model,id)*scale+v
    return [node.x+p.x-center.x+depth*Math.cos(angle),node.y+p.y-center.y+depth*Math.sin(angle)].join(" ")
  }
  if (id === "photosensor_organ_1") {
    // Both arcs meet at the two inside corners of the mounting strip.
    const arc = sag => Array.from({length:25},(_,i) => {
      const t = i/12-1
      return point(t*half,-width/2+sag*width*(1-t*t))
    })
    return [{ fill:"#97bdaf", opacity:1, d:"M "+[...arc(.90),...arc(.36).reverse().slice(1,-1)].join(" L ")+" Z" }]
  }
  const sign = id === "jet_organ_1" ? 1 : -1
  const arrow = [[0,.39],[.46,-.03],[.16,-.03],[.16,-.38],[-.16,-.38],[-.16,-.03],[-.46,-.03]]
  return [{fill:"#d3dfbe",opacity:1,d:"M "+arrow.map(([u,v]) => point(u*Math.min(width,half),sign*v*width)).join(" L ")+" Z"}]
}
export function renderPart(node, body) {
  const appearance = node.model.appearance || {}
  const external = node.category === 'external_organ'
  const plate = node.category === "internal_organ" && plates[node.componentId]
  const bodyStroke = node.category === "body" && appearance.stroke !== "none" && appearance.stroke
    ? Math.min((appearance.stroke_width_px ?? 1) * 1.3, node.size.width_px / 2) : 0
  // SVG strokes straddle their path: inset the centreline by half a stroke.
  const solid = bodyStroke ? { ...node, size: {
    width_px: node.size.width_px - bodyStroke, length_px: node.size.length_px - bodyStroke
  }} : node
  return {
    antennaMount: node.componentId === 'antenna_organ_1' ? {
      x: node.x, y: node.y, scale: node.displayScale || 1,
      normal: body ? capsulePoint(body, node.anchorPpm ?? 0).angle : -90,
      state: node.antenna || [0, 2]
    } : null,
    details: plate ? plate.layers.map(([fill,d]) => ({ fill, d: scaledPath(d,node.size), opacity: 0.9 })) : external ? surfaceMarks(node,body) : [],
    interior: body && node.category === 'internal_organ' ? { host:body.id, x:node.x, y:node.y } : null,
    hostClip: body && node.componentId !== 'antenna_organ_1' ? { x: body.x, y: body.y, size: body.size, angle: (body.rotationMdeg || 0) * Math.PI / 180000 } : null,
    id: node.id,
    d: external ? externalPath(node, body, grooveOffset(node.model,node.componentId)) : plate ? scaledPath(plate.shell,node.size) : solidPath(solid),
    transform: external ? '' : `translate(${node.x} ${node.y}) rotate(${(node.rotationMdeg || 0) / 1000})`,
    fill: external ? 'none' : plate?.colors?.[0] || atlasInk(appearance.fill) || 'none',
    stroke: node.category === 'body' && /^#[0-9a-f]{6}$/i.test(appearance.stroke)
      ? atlasInk(appearance.stroke).replace(/[0-9a-f]{2}/gi, c => Math.round(parseInt(c,16)*0.77).toString(16).padStart(2,'0'))
      : plate?.colors?.[1] || atlasInk(appearance.stroke) || 'none',
    fillOpacity: node.category === 'body' ? 0.48 : 0.72,
    strokeWidth: bodyStroke || surfaceWidth(node.model,node.componentId),
    order: node.category === 'body' ? 0 : !external ? 1 : node.model.assembly === 'wrap' ? 2 : 3,
  }
}

export function organismRenderParts(composition, definitions, states = {}) {
  const components = Object.values(composition.components || {})
  const nodes = components.flatMap(component => {
    const definition = definitions.get(component.component || component.component_id)
    if (!definition?.model) return []
    const placement = component.placement || {}
    return [{ id: component.id, antenna: states[component.id]?.antenna, componentId: definition.id || component.component || component.component_id, category: definition.category, model: definition.model,
      size: placement.size || definition.model.size, x: placement.position?.x ?? 0, y: placement.position?.y ?? 0,
      rotationMdeg: placement.rotation_mdeg || 0, hostBody: placement.host_body,
      anchorPpm: placement.surface_anchor?.perimeter_ppm, hasPosition: !!placement.position }]
  })
  const byId = new Map(nodes.map(node => [node.id, node]))
  const root = byId.get(composition.root_body) || nodes.find(node => node.category === 'body')
  const origin = { x: root?.x || 0, y: root?.y || 0 }
  const interiorCounts = new Map()
  for (const node of nodes) {
    const body = byId.get(node.hostBody)
    if (!body) continue
    if (node.model.assembly === 'wrap') { node.x = body.x; node.y = body.y }
    if (node.model.assembly === 'interior') {
      const index = interiorCounts.get(body.id) || 0
      if (!node.hasPosition) Object.assign(node, interiorPosition(body, index))
      interiorCounts.set(body.id, index + 1)
    }
    // The server sweeps the antenna from its rounded simulation mount.
    if (node.model.assembly === 'surface' && node.anchorPpm != null &&
        !(node.componentId === 'antenna_organ_1' && node.hasPosition)) {
      Object.assign(node, capsulePoint(body, node.anchorPpm))
    }
  }
  for (const node of nodes) { node.x -= origin.x; node.y -= origin.y }
  return nodes.map(node => renderPart(node, byId.get(node.hostBody))).sort((a, b) => a.order - b.order)
}
