use super::{Drive, Geometry, TickTerrain, execute_with_matter, geometry, integrate, pose};
use crate::domain::{World, organism::OrganismInstance, world::WorldMatter};

struct Body<'a> {
    organism: &'a mut OrganismInstance,
    geometry: Geometry,
    drive: Drive,
    center: [f64; 2],
}

impl Body<'_> {
    fn weight(&self) -> f64 {
        // Approximate the area of the swept scan, not the number of cells
        // occupied by a body in a fixed grid.
        (self.geometry.radius + super::MAX_SPEED * super::DT + 4.0).powi(2)
    }
}

// Weighted spatial bisection. A leaf owns whole bodies, not terrain: movement
// and scans can cross any number of boundaries without clipping or duplication.
fn partition<'a>(mut bodies: Vec<Body<'a>>, leaves: &mut Vec<Vec<Body<'a>>>) {
    let total: f64 = bodies.iter().map(Body::weight).sum();
    if bodies.len() <= 1 || (bodies.len() <= 16 && total <= 8.0 * 50.0 * 50.0) {
        leaves.push(bodies);
        return;
    }
    let span = |axis: usize| {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for body in &bodies {
            lo = lo.min(body.center[axis]);
            hi = hi.max(body.center[axis]);
        }
        hi - lo
    };
    let axis = usize::from(span(1) > span(0));
    bodies.sort_unstable_by(|a, b| {
        a.center[axis]
            .total_cmp(&b.center[axis])
            .then_with(|| a.organism.id.cmp(&b.organism.id))
    });
    let mut left = 0.0;
    let mut best = f64::INFINITY;
    let mut split = 1;
    for (i, body) in bodies[..bodies.len() - 1].iter().enumerate() {
        left += body.weight();
        let imbalance = (total - 2.0 * left).abs();
        if imbalance < best {
            best = imbalance;
            split = i + 1;
        }
    }
    let right = bodies.split_off(split);
    partition(bodies, leaves);
    partition(right, leaves);
}

pub(crate) fn advance_regions(
    updated: &mut World,
    snapshot: &World,
    terrain: &TickTerrain<'_>,
    matter: &mut WorldMatter,
) {
    // Preserve BTreeMap order for competing intakes, ejection IDs and journals.
    // Integration only reads the old world and mutates its own body.
    let mut bodies = Vec::with_capacity(updated.organisms.len());
    for organism in updated.organisms.values_mut() {
        let Some(geometry) = geometry(organism) else {
            continue;
        };
        let drive = execute_with_matter(
            organism,
            geometry.mass.local_com,
            snapshot,
            terrain.registry,
            matter,
        );
        let p = pose(organism).translation.vector;
        bodies.push(Body {
            organism,
            geometry,
            drive,
            center: [p.x, p.y],
        });
    }
    if bodies.is_empty() {
        return;
    }
    let mut leaves = Vec::new();
    partition(bodies, &mut leaves);
    // Revisit the last working set first instead of cycling through the FIFO.
    if snapshot.tick % 2 == 1 {
        leaves.reverse();
        for leaf in &mut leaves {
            leaf.reverse();
        }
    }
    crate::simulation_jobs::for_each(leaves.into_iter(), |batch| {
        let mut local = terrain.fork();
        for body in batch {
            integrate(
                body.organism,
                snapshot,
                &mut local,
                body.geometry,
                body.drive,
            );
        }
    });
}
