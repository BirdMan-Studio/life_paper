// World-only visual simulation. Coordinates are in each host capsule's local frame.
function confine(p, half, radius) {
  const limit = Math.max(0, radius - p.r)
  const cx = Math.max(-half, Math.min(half, p.x))
  const dx = p.x - cx, dy = p.y
  const distance = Math.hypot(dx, dy)
  if (distance <= limit) return
  const nx = dx / distance, ny = dy / distance
  p.x = cx + nx * limit
  p.y = ny * limit
  const outward = p.vx * nx + p.vy * ny
  if (outward > 0) {
    p.vx -= 1.84 * outward * nx
    p.vy -= 1.84 * outward * ny
  }
}

export function advanceOrgans(particles, half, radius, dt, random = Math.random) {
  for (const [i,p] of particles.entries()) {
    if (p.x == null) {
      const room = Math.max(0, radius - p.r)
      for (let attempt = 0; attempt < 48; attempt++) {
        p.x = (random()*2-1)*(half+room)
        p.y = (random()*2-1)*room
        if (Math.hypot(Math.max(0,Math.abs(p.x)-half),p.y) <= room &&
            particles.slice(0,i).every(q => Math.hypot(p.x-q.x,p.y-q.y) >= p.r+q.r)) break
      }
      p.angle = random()*2*Math.PI
      p.vx = Math.cos(p.angle)*1.5
      p.vy = Math.sin(p.angle)*1.5
      confine(p,half,radius)
    }
    if (!dt) continue
    // Gently wandering force opposed by fluid drag, in px/s².
    p.angle += (random()-.5)*2.4*Math.sqrt(dt)
    p.vx += (1.1*Math.cos(p.angle)-.38*p.vx)*dt
    p.vy += (1.1*Math.sin(p.angle)-.38*p.vy)*dt
    p.x += p.vx*dt
    p.y += p.vy*dt
    for (let j=0; j<i; j++) {
      const q = particles[j]
      const dx = p.x-q.x, dy = p.y-q.y, distance = Math.hypot(dx,dy)
      const overlap = p.r+q.r-distance
      if (overlap <= 0) continue
      const nx = distance ? dx/distance : 1, ny = distance ? dy/distance : 0
      const impulse = Math.max(0,-.85*((p.vx-q.vx)*nx+(p.vy-q.vy)*ny))
      p.x += nx*overlap/2; p.y += ny*overlap/2
      q.x -= nx*overlap/2; q.y -= ny*overlap/2
      p.vx += nx*impulse; p.vy += ny*impulse
      q.vx -= nx*impulse; q.vy -= ny*impulse
      confine(q,half,radius)
    }
    confine(p,half,radius)
  }
}
