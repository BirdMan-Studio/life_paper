use crate::domain::{
    MapPosition, World,
    organism::{ComponentInstance, OrganismInstance},
    organism_component::{ComponentAction, builtin_component_api},
    terrain::TerrainRegistry,
};
use rapier2d_f64::{parry::query::contact, prelude::*};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const DT: f64 = 0.05;
const STEPS: usize = 20;
const THRUST_PER_MG: f64 = 8.0;
const EJECTA_SPEED_PX_PER_SECOND: f64 = 40.0;
const MAX_SPEED: f64 = 120.0;
const MAX_ANGULAR_SPEED: f64 = 3.0;
const MAX_RADIUS: f64 = 512.0;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct MotionState {
    pub x: f64,
    pub y: f64,
    pub angle_rad: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub angular_velocity: f64,
}

impl MotionState {
    fn valid(&self) -> bool {
        [
            self.x,
            self.y,
            self.angle_rad,
            self.velocity_x,
            self.velocity_y,
            self.angular_velocity,
        ]
        .into_iter()
        .all(f64::is_finite)
            && self.x.abs() < f64::from(i32::MAX) - 2048.0
            && self.y.abs() < f64::from(i32::MAX) - 2048.0
    }
}

fn local_position(part: &ComponentInstance, organism: &OrganismInstance) -> Vector<f64> {
    let p = part
        .placement
        .position
        .or_else(|| {
            part.placement
                .host_body
                .and_then(|id| organism.composition.components.get(&id))
                .and_then(|host| host.placement.position)
        })
        .unwrap_or_default();
    vector![f64::from(p.x), f64::from(p.y)]
}

struct Geometry {
    shape: SharedShape,
    mass: MassProperties,
    radius: f64,
}

fn geometry(organism: &OrganismInstance) -> Option<Geometry> {
    let mut shapes = Vec::new();
    let mut masses = Vec::new();
    let mut radius: f64 = 0.0;
    for (id, part) in &organism.composition.components {
        let state = organism.component_states.get(id)?;
        let p = local_position(part, organism);
        // Only bodies have thickness and no host in the normalized composition.
        let body = part.placement.host_body.is_none() && part.placement.size.width_px > 0;
        let mass = state.properties.mass_mg.unwrap_or(1_000).max(1) as f64 / 1000.0;
        let angle = f64::from(part.placement.rotation_mdeg).to_radians() / 1000.0;
        let inertia = if body {
            let size = part.placement.size;
            let r = f64::from(size.width_px) / 2.0;
            let half = f64::from(size.length_px - size.width_px) / 2.0;
            radius = radius.max(p.norm() + half + r);
            shapes.push((Isometry::new(p, angle), SharedShape::capsule_x(half, r)));
            mass * (f64::from(size.length_px).powi(2) + f64::from(size.width_px).powi(2)) / 12.0
        } else {
            0.0
        };
        masses.push(MassProperties::new(Point::from(p), mass, inertia));
    }
    if shapes.is_empty() || radius > MAX_RADIUS {
        return None;
    }
    Some(Geometry {
        shape: SharedShape::compound(shapes),
        mass: masses.into_iter().sum(),
        radius,
    })
}

fn pose(organism: &OrganismInstance) -> Isometry<f64> {
    if let Some(motion) = organism.motion.as_ref().filter(|m| m.valid()) {
        Isometry::new(vector![motion.x, motion.y], motion.angle_rad)
    } else {
        Isometry::new(
            vector![
                f64::from(organism.position.x),
                f64::from(organism.position.y)
            ],
            f64::from(organism.rotation_mdeg).to_radians() / 1000.0,
        )
    }
}

mod terrain_cache;
mod regions;
pub(crate) use regions::advance_regions;
pub(crate) use terrain_cache::{TerrainPages, TickTerrain};

fn legal(
    world: &World,
    terrain: &mut TickTerrain<'_>,
    shape: &SharedShape,
    p: &Isometry<f64>,
) -> bool {
    let aabb = shape.compute_aabb(p);
    let tile = Cuboid::new(vector![0.5, 0.5]);
    for y in (aabb.mins.y.floor() as i32)..=(aabb.maxs.y.floor() as i32) {
        for x in (aabb.mins.x.floor() as i32)..=(aabb.maxs.x.floor() as i32) {
            if terrain.blocked(world, x, y)
                && contact(
                    p,
                    shape.as_ref(),
                    &Isometry::translation(f64::from(x) + 0.5, f64::from(y) + 0.5),
                    &tile,
                    0.0,
                )
                .map_or(true, |hit| hit.is_some_and(|hit| hit.dist < -0.01))
            {
                return false;
            }
        }
    }
    true
}

fn publish(organism: &mut OrganismInstance, p: &Isometry<f64>, velocity: Vector<f64>, omega: f64) {
    let angle = p.rotation.angle().rem_euclid(std::f64::consts::TAU);
    organism.position = MapPosition {
        x: p.translation.x.floor() as i32,
        y: p.translation.y.floor() as i32,
    };
    organism.rotation_mdeg = ((angle.to_degrees() * 1000.0).round() as i32).rem_euclid(360_000);
    organism.motion = Some(MotionState {
        x: p.translation.x,
        y: p.translation.y,
        angle_rad: angle,
        velocity_x: velocity.x,
        velocity_y: velocity.y,
        angular_velocity: omega,
    });
}

pub(crate) fn can_place(
    organism: &OrganismInstance,
    world: &World,
    terrains: &TerrainRegistry,
) -> bool {
    geometry(organism).is_some_and(|g| legal(world, &mut TickTerrain::new(terrains), &g.shape, &pose(organism)))
}

/// Find a nearby legal origin without changing valid old save positions.
pub fn place(organism: &mut OrganismInstance, world: &World, terrains: &TerrainRegistry) -> bool {
    place_cached(organism, world, &mut TickTerrain::new(terrains))
}

fn place_cached(organism: &mut OrganismInstance, world: &World, terrain: &mut TickTerrain<'_>) -> bool {
    let Some(g) = geometry(organism) else {
        return false;
    };
    let p = pose(organism);
    if legal(world, terrain, &g.shape, &p) {
        return true;
    }
    for radius in (16i32..=256).step_by(16) {
        for y in (-radius..=radius).step_by(16) {
            for x in (-radius..=radius).step_by(16) {
                if x.abs() != radius && y.abs() != radius {
                    continue;
                }
                let candidate = Isometry::new(
                    p.translation.vector + vector![f64::from(x), f64::from(y)],
                    p.rotation.angle(),
                );
                if legal(world, terrain, &g.shape, &candidate) {
                    publish(organism, &candidate, Vector::zeros(), 0.0);
                    return true;
                }
            }
        }
    }
    false
}

fn preview_charge(budget: u64, cost: u64) -> (u64, f64) {
    let paid = budget.min(cost);
    (
        paid,
        if cost == 0 {
            1.0
        } else {
            paid as f64 / cost as f64
        },
    )
}

fn spend(organism: &mut OrganismInstance, mut cost: u64) -> u64 {
    let requested = cost;
    if let Some(root) = organism.composition.root_body {
        if let Some(state) = organism.component_states.get_mut(&root) {
            let paid = cost.min(state.energy_mj);
            state.energy_mj -= paid;
            cost -= paid;
        }
    }
    for state in organism.component_states.values_mut() {
        let paid = cost.min(state.energy_mj);
        state.energy_mj -= paid;
        cost -= paid;
        if cost == 0 {
            break;
        }
    }
    requested - cost
}

#[derive(Default)]
struct Drive {
    force: Vector<f64>,
    torque: f64,
}

/// Settle energy, air intake, and prototype jet thrust once per tick.
#[cfg(test)]
fn execute(
    organism: &mut OrganismInstance,
    center: Point<f64>,
    world: &World,
    terrains: &TerrainRegistry,
) -> Drive {
    let mut matter = world.matter.clone();
    execute_with_matter(organism, center, world, terrains, &mut matter)
}

fn execute_with_matter(
    organism: &mut OrganismInstance,
    center: Point<f64>,
    world: &World,
    terrains: &TerrainRegistry,
    matter: &mut crate::domain::world::WorldMatter,
) -> Drive {
    let mut base = 0u64;
    for (id, state) in &organism.component_states {
        if state.durability == 0 {
            continue;
        }
        let Some(part) = organism.composition.components.get(id) else {
            continue;
        };
        let builtin = builtin_component_api(part.component.as_str());
        let api = state.properties.api.as_ref().unwrap_or(&builtin);
        base = base
            .saturating_add(u64::from(
                api.base_energy_mj.or(builtin.base_energy_mj).unwrap_or(0),
            ))
            .saturating_add(u64::from(api.jet.as_ref().map_or(0, |s| s.base_energy_mj)))
            .saturating_add(u64::from(
                api.absorption.as_ref().map_or(0, |s| s.base_energy_mj),
            ));
    }
    if spend(organism, base) < base {
        organism.ai.pending_commands.clear();
        return Drive::default();
    }
    let mut drive = Drive::default();
    let commands: BTreeMap<_, _> = organism
        .ai
        .pending_commands
        .iter()
        .map(|command| (command.component_id, command.clone()))
        .collect();
    for command in commands.values() {
        if matches!(command.action, ComponentAction::React { .. }) {
            super::reaction::settle(organism, command);
        }
    }
    // Only successful exchanges consume the remaining variable-energy budget.
    let mut budget = organism
        .component_states
        .values()
        .fold(0u64, |sum, state| sum.saturating_add(state.energy_mj));
    for command in commands.into_values() {
        let exchange_source = crate::domain::world::MatterSource {
            organism_id: organism.id,
            component_id: command.component_id,
        };
        let Some(part) = organism.composition.components.get(&command.component_id) else {
            continue;
        };
        let Some(state) = organism.component_states.get(&command.component_id) else {
            continue;
        };
        if state.durability == 0 {
            continue;
        }
        let builtin = builtin_component_api(part.component.as_str());
        let api = state.properties.api.as_ref().unwrap_or(&builtin);
        let (rate_mg_per_tick, material, angle_deg, in_place) = match command.action {
            ComponentAction::MoveAntenna { angle_deg, length_px } => {
                if part.component.as_str() == "antenna_organ_1" && (-60.0..=60.0).contains(&angle_deg)
                    && (2.0..=40.0).contains(&length_px) {
                    organism.component_states.get_mut(&command.component_id).unwrap().antenna = Some([angle_deg,length_px]);
                }
                continue;
            }
            ComponentAction::React { .. } => continue,
            ComponentAction::JetInPlace {
                material,
                rate_mg_per_tick,
            } => (rate_mg_per_tick, material, 0.0, true),
            ComponentAction::Jet {
                rate_mg_per_tick,
                material,
                angle_deg,
            } => (rate_mg_per_tick, material, angle_deg, false),
            ComponentAction::AbsorbAir { rate_ml_per_tick } => {
                let Some(spec) = api.absorption.clone() else {
                    continue;
                };
                let host = part.placement.host_body;
                let intake = pose(organism) * Point::from(local_position(part, organism));
                let terrain = terrains.get(
                    world
                        .terrain_at(MapPosition {
                            x: intake.x.floor() as i32,
                            y: intake.y.floor() as i32,
                        })
                        .as_str(),
                );
                if !terrain.is_some_and(|t| {
                    t.allows_air_absorption && t.id.as_str() != "deep_water" && !t.blocks_movement
                }) || !rate_ml_per_tick.is_finite()
                    || !(0.0..=5.0).contains(&rate_ml_per_tick)
                {
                    continue;
                }
                let efficiency = (f64::from(state.durability)
                    / f64::from(state.properties.max_durability.max(1)))
                .min(1.0);
                let rate = (rate_ml_per_tick * 2.0).floor() / 2.0;
                let volume = rate
                    * spec
                        .gas_throughput_fraction(rate * 1.293, rate)
                        .unwrap_or(0.0)
                    * efficiency;
                let Some(host) = host else {
                    continue;
                };
                let Some(target) = organism
                    .component_states
                    .get(&host)
                    .filter(|s| s.durability > 0)
                else {
                    continue;
                };
                let used = target
                    .container
                    .gas_contents_ul
                    .values()
                    .fold(0u64, |a, b| a.saturating_add(*b));
                let free = target.container.gas_capacity_ul.saturating_sub(used)
                    .saturating_sub(target.reaction_gas_fraction.values().sum::<f64>().ceil() as u64);
                let volume_ul = (volume * 1000.0).min(free as f64);
                if volume_ul <= 0.0 {
                    continue;
                }
                let cost =
                    (f64::from(spec.max_variable_energy_mj) * volume_ul / 5000.0).ceil() as u64;
                let (paid, fraction) = preview_charge(budget, cost);
                let total_ul = ((volume_ul * fraction).floor() as u64).min(free);
                if total_ul == 0 {
                    continue;
                }
                let intake_state = organism
                    .component_states
                    .get_mut(&command.component_id)
                    .unwrap();
                let numerator = total_ul * 21 + u64::from(intake_state.oxygen_remainder % 100);
                intake_state.oxygen_remainder = (numerator % 100) as u8;
                let oxygen_ul = numerator / 100;
                matter.record_gas_exchange(
                    MapPosition {
                        x: intake.x.floor() as i32,
                        y: intake.y.floor() as i32,
                    },
                    exchange_source,
                    [
                        (
                            crate::domain::element::ElementId::new("oxygen").unwrap(),
                            oxygen_ul,
                        ),
                        (
                            crate::domain::element::ElementId::new("nitrogen").unwrap(),
                            total_ul - oxygen_ul,
                        ),
                    ]
                    .into(),
                    BTreeMap::new(),
                );
                let container = &mut organism.component_states.get_mut(&host).unwrap().container;
                for (id, amount) in [("oxygen", oxygen_ul), ("nitrogen", total_ul - oxygen_ul)] {
                    if amount == 0 {
                        continue;
                    }
                    *container
                        .gas_contents_ul
                        .entry(crate::domain::element::ElementId::new(id).unwrap())
                        .or_default() += amount;
                }
                budget -= spend(organism, paid);
                continue;
            }
            ComponentAction::AbsorbMatter { rate_mg_per_tick } => {
                let Some(spec) = api.absorption.clone() else {
                    continue;
                };
                if spec.validate(rate_mg_per_tick).is_err() {
                    continue;
                }
                let Some(host) = part.placement.host_body else {
                    continue;
                };
                let intake = pose(organism) * Point::from(local_position(part, organism));
                let position = MapPosition {
                    x: intake.x.floor() as i32,
                    y: intake.y.floor() as i32,
                };
                let efficiency = (f64::from(state.durability)
                    / f64::from(state.properties.max_durability.max(1)))
                .min(1.0);
                let Some(target) = organism
                    .component_states
                    .get(&host)
                    .filter(|s| s.durability > 0)
                else {
                    continue;
                };
                let used: f64 = target.container.non_gas_contents_mg.values().sum();
                let free = (target.container.non_gas_capacity_mg as f64 - used).max(0.0);
                let quantum =
                    f64::from(spec.max_rate_mg_per_tick) / f64::from(spec.subdivisions.max(1));
                if quantum <= 0.0 {
                    continue;
                }
                let rate = (rate_mg_per_tick / quantum).floor() * quantum * efficiency;
                // Initial nutrient particles use an explicit game density of 1.5 g/mL.
                let rate = rate * spec.throughput_fraction(rate, rate / 1500.0).unwrap_or(0.0);
                let rate = rate.min(free);
                if rate <= 0.0 {
                    continue;
                }
                let mut charge = 0;
                let Ok(absorbed) = matter.absorb_with_limit(
                    world,
                    position,
                    5,
                    Some(exchange_source),
                    |available| {
                        let rate = rate.min(available);
                        if rate <= 0.0 {
                            return 0.0;
                        }
                        let cost = spec
                            .energy_cost(rate)
                            .saturating_sub(u64::from(spec.base_energy_mj));
                        let (paid, fraction) = preview_charge(budget, cost);
                        charge = paid;
                        rate * fraction
                    },
                ) else {
                    continue;
                };
                if !absorbed.values().any(|&amount| amount > 0.0) {
                    continue;
                }
                let target = &mut organism.component_states.get_mut(&host).unwrap().container;
                for (id, amount) in absorbed {
                    *target.non_gas_contents_mg.entry(id).or_default() += amount;
                }
                budget -= spend(organism, charge);
                continue;
            }
        };
        let Some(spec) = api.jet.as_ref() else {
            continue;
        };
        if spec.max_rate_mg_per_tick == 0 {
            continue;
        }
        if spec.validate(rate_mg_per_tick).is_err() {
            continue;
        }
        let quantum = f64::from(spec.max_rate_mg_per_tick) / f64::from(spec.subdivisions.max(1));
        let rate = (rate_mg_per_tick / quantum).floor() * quantum;
        if !angle_deg.is_finite() || !(-5.0..=5.0).contains(&angle_deg) {
            continue;
        }
        let Some(host) = part.placement.host_body else {
            continue;
        };
        let Some(source) = organism
            .component_states
            .get(&host)
            .filter(|s| s.durability > 0)
        else {
            continue;
        };
        let Ok(id) = crate::domain::element::ElementId::new(&material) else {
            continue;
        };
        let gas_ul = source
            .container
            .gas_contents_ul
            .get(&id)
            .copied()
            .unwrap_or(0);
        // Reference mg/mL is independent of 2D areal density.
        let gas_density = match material.as_str() {
            "hydrogen" => Some(0.0899),
            "oxygen" => Some(1.429),
            "nitrogen" => Some(1.251),
            "carbon_dioxide" => Some(1.977),
            "ammonia" => Some(0.771),
            "water" => Some(0.804),
            _ => None,
        };
        let is_gas = gas_ul > 0;
        let density = if is_gas {
            let Some(density) = gas_density else {
                continue;
            };
            density
        } else {
            1500.0
        };
        let available = if is_gas {
            gas_ul as f64 / 1000.0 * density
        } else {
            source
                .container
                .non_gas_contents_mg
                .get(&id)
                .copied()
                .unwrap_or(0.0)
        };
        if !available.is_finite() || available <= 0.0 {
            continue;
        }
        // Keep the volume cap and stock in µL; never recover them from rounded mass.
        let (rate, candidate_ul) = if is_gas {
            let limit_ul = spec
                .max_gas_rate_ml_per_tick
                .or(spec.max_rate_ml_per_tick)
                .map_or(gas_ul, |ml| gas_ul.min(u64::from(ml) * 1000));
            let ul = (rate * 1000.0 / density).min(limit_ul as f64);
            (rate.min(ul / 1000.0 * density), ul)
        } else {
            let rate = rate.min(available);
            (
                rate * spec
                    .throughput_fraction(rate, rate / density)
                    .unwrap_or(0.0),
                0.0,
            )
        };
        if rate <= 0.0 {
            continue;
        }
        let efficiency = (f64::from(state.durability)
            / f64::from(state.properties.max_durability.max(1)))
        .min(1.0);
        let cost = spec
            .energy_cost(rate)
            .saturating_sub(u64::from(spec.base_energy_mj));
        let angle = f64::from(part.placement.rotation_mdeg).to_radians() / 1000.0
            + angle_deg.round().to_radians();
        let r = local_position(part, organism) - center.coords;
        let outlet = pose(organism) * Point::from(local_position(part, organism));
        let (paid, fraction) = preview_charge(budget, cost);
        let mut actual_mass = rate * efficiency * fraction;
        if actual_mass <= 0.0 {
            continue;
        }
        if is_gas {
            let source = &mut organism.component_states.get_mut(&host).unwrap().container;
            let used_ul = ((candidate_ul * efficiency * fraction).floor() as u64).min(gas_ul);
            if used_ul == 0 {
                continue;
            }
            actual_mass = used_ul as f64 / 1000.0 * density;
            if used_ul == gas_ul {
                source.gas_contents_ul.remove(&id);
            } else {
                source.gas_contents_ul.insert(id.clone(), gas_ul - used_ul);
            }
            matter.record_gas_exchange(
                MapPosition {
                    x: outlet.x.floor() as i32,
                    y: outlet.y.floor() as i32,
                },
                exchange_source,
                BTreeMap::new(),
                [(id, used_ul)].into(),
            );
        } else {
            if actual_mass > 0.0 {
                let rotation = pose(organism).rotation;
                let direction = rotation * vector![angle.cos(), angle.sin()];
                let mut velocity = Vector::zeros();
                if !in_place {
                    velocity = direction * EJECTA_SPEED_PX_PER_SECOND;
                    if let Some(motion) = organism.motion.as_ref().filter(|motion| motion.valid()) {
                        let offset = rotation * r;
                        velocity += vector![motion.velocity_x, motion.velocity_y]
                            + vector![-offset.y, offset.x] * motion.angular_velocity;
                    }
                }
                if matter
                    .eject(
                        [outlet.x, outlet.y],
                        [velocity.x, velocity.y],
                        [(id.clone(), actual_mass)].into(),
                        exchange_source,
                    )
                    .is_err()
                {
                    continue;
                }
                let source = &mut organism.component_states.get_mut(&host).unwrap().container;
                let remaining = (available - actual_mass).max(0.0);
                if remaining == 0.0 {
                    source.non_gas_contents_mg.remove(&id);
                } else {
                    source.non_gas_contents_mg.insert(id, remaining);
                }
            }
        }
        budget -= spend(organism, paid);
        if !in_place {
            let force = -vector![angle.cos(), angle.sin()] * actual_mass * THRUST_PER_MG;
            drive.force += force;
            drive.torque += r.x * force.y - r.y * force.x;
        }
    }
    if organism.component_states.values().all(|s| s.energy_mj == 0) {
        organism.ai.pending_commands.clear();
    }
    drive
}

fn damping(
    world: &World,
    terrain: &mut TickTerrain<'_>,
    shape: &SharedShape,
    p: &Isometry<f64>,
) -> (f64, f64) {
    let aabb = shape.compute_aabb(p);
    let mut linear = 0.0;
    let mut angular = 0.0;
    let mut count = 0.0;
    // Sample the union shape, so overlapping bodies do not double-count terrain.
    for y in ((aabb.mins.y.floor() as i32)..=(aabb.maxs.y.floor() as i32)).step_by(4) {
        for x in ((aabb.mins.x.floor() as i32)..=(aabb.maxs.x.floor() as i32)).step_by(4) {
            if !shape.contains_point(p, &point![f64::from(x) + 0.5, f64::from(y) + 0.5]) {
                continue;
            }
            let Some(t) = terrain.get(world, x, y) else {
                continue;
            };
            let fallback = match t.id.as_str() {
                "swamp" => 4.0,
                "pond" | "shallow_water" => 1.0,
                _ if t.slows_movement => 1.5,
                _ => 0.4,
            };
            linear += t
                .linear_damping
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(fallback);
            angular += t
                .angular_damping
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(fallback + 0.2);
            count += 1.0;
        }
    }
    if count == 0.0 {
        (0.4, 0.6)
    } else {
        (linear / count, angular / count)
    }
}

#[derive(Clone, Copy)]
struct ScanRect {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

impl ScanRect {
    // Inclusive bounds. Keep the original row order for collider insertion.
    fn visit_new(self, previous: Option<Self>, mut visit: impl FnMut(i32, i32)) {
        for y in self.top..=self.bottom {
            if let Some(old) = previous
                && (old.top..=old.bottom).contains(&y)
                && old.left <= self.right && old.right >= self.left
            {
                for x in self.left..old.left {
                    visit(x, y);
                }
                if old.right < self.right {
                    for x in old.right + 1..=self.right {
                        visit(x, y);
                    }
                }
            } else {
                for x in self.left..=self.right {
                    visit(x, y);
                }
            }
        }
    }
}

#[cfg(test)]
pub fn advance(organism: &mut OrganismInstance, world: &World, terrains: &TerrainRegistry) {
    let mut matter = world.matter.clone();
    advance_with_matter(organism, world, terrains, &mut matter);
}

pub fn advance_with_matter(
    organism: &mut OrganismInstance,
    world: &World,
    terrains: &TerrainRegistry,
    matter: &mut crate::domain::world::WorldMatter,
) {
    advance_cached(organism, world, &mut TickTerrain::new(terrains), matter);
}

pub(crate) fn advance_cached(
    organism: &mut OrganismInstance,
    world: &World,
    terrain: &mut TickTerrain<'_>,
    matter: &mut crate::domain::world::WorldMatter,
) {
    let Some(g) = geometry(organism) else {
        return;
    };
    let drive = execute_with_matter(organism, g.mass.local_com, world, terrain.registry, matter);
    integrate(organism, world, terrain, g, drive);
}

fn integrate(
    organism: &mut OrganismInstance,
    world: &World,
    terrain: &mut TickTerrain<'_>,
    g: Geometry,
    drive: Drive,
) {
    if !place_cached(organism, world, terrain) {
        publish(organism, &pose(organism), Vector::zeros(), 0.0);
        return;
    }
    let mut bodies = RigidBodySet::new();
    let mut colliders = ColliderSet::new();
    let p = pose(organism);
    let initial = organism
        .motion
        .clone()
        .filter(|m| m.valid())
        .unwrap_or_default();
    let handle = bodies.insert(
        RigidBodyBuilder::dynamic()
            .position(p)
            .linvel(vector![initial.velocity_x, initial.velocity_y].cap_magnitude(MAX_SPEED))
            .angvel(
                initial
                    .angular_velocity
                    .clamp(-MAX_ANGULAR_SPEED, MAX_ANGULAR_SPEED),
            )
            .additional_mass_properties(g.mass)
            .ccd_enabled(true)
            .can_sleep(false)
            .build(),
    );
    colliders.insert_with_parent(
        ColliderBuilder::new(g.shape.clone())
            .density(0.0)
            .friction(0.0)
            .restitution(0.0)
            .build(),
        handle,
        &mut bodies,
    );
    let mut pipeline = PhysicsPipeline::new();
    let mut islands = IslandManager::new();
    let mut broad = BroadPhaseMultiSap::new();
    let mut narrow = NarrowPhase::new();
    let mut impulse = ImpulseJointSet::new();
    let mut multibody = MultibodyJointSet::new();
    let mut ccd = CCDSolver::new();
    let params = IntegrationParameters {
        dt: DT,
        max_ccd_substeps: 8,
        ..Default::default()
    };
    let mut added = HashSet::new();
    let mut previous_scan = None;
    for _ in 0..STEPS {
        let body = &mut bodies[handle];
        let rotation = *body.rotation();
        body.reset_forces(false);
        body.reset_torques(false);
        body.apply_impulse(rotation * drive.force * DT, true);
        body.apply_torque_impulse(drive.torque * DT, true);
        let (linear, angular) = damping(world, terrain, &g.shape, body.position());
        body.set_linvel(
            (body.linvel() * (-linear * DT).exp()).cap_magnitude(MAX_SPEED),
            false,
        );
        body.set_angvel(
            (body.angvel() * (-angular * DT).exp()).clamp(-MAX_ANGULAR_SPEED, MAX_ANGULAR_SPEED),
            false,
        );
        // A disk around the assembly origin covers every orientation this substep.
        let origin = body.translation();
        let reach = g.radius
            + MAX_SPEED * DT
            + g.mass.local_com.coords.norm() * MAX_ANGULAR_SPEED * DT
            + 4.0;
        let scan = ScanRect {
            left: (origin.x - reach).floor() as i32,
            right: (origin.x + reach).ceil() as i32,
            top: (origin.y - reach).floor() as i32,
            bottom: (origin.y + reach).ceil() as i32,
        };
        // Static colliders persist across substeps of this body only. On a
        // reversal, added still deduplicates walls from older rectangles.
        scan.visit_new(previous_scan, |x, y| {
            if terrain.blocked(world, x, y) && added.insert((x, y)) {
                colliders.insert(
                    ColliderBuilder::cuboid(0.5, 0.5)
                        .translation(vector![f64::from(x) + 0.5, f64::from(y) + 0.5])
                        .friction(0.0)
                        .restitution(0.0)
                        .build(),
                );
            }
        });
        previous_scan = Some(scan);
        pipeline.step(
            &Vector::zeros(),
            &params,
            &mut islands,
            &mut broad,
            &mut narrow,
            &mut bodies,
            &mut colliders,
            &mut impulse,
            &mut multibody,
            &mut ccd,
            None,
            &(),
            &(),
        );
        // Rapier resolves sliding contacts; reject any residual overlap conservatively.
        let body = &mut bodies[handle];
        if !legal(world, terrain, &g.shape, body.position()) {
            let proposed = *body.position();
            let mut safe = pose(organism);
            let mut velocity = *body.linvel();
            // Preserve a legal tangent when contact correction leaves a small overlap.
            for axis in 0..2 {
                let mut candidate = safe;
                candidate.translation.vector[axis] = proposed.translation.vector[axis];
                if legal(world, terrain, &g.shape, &candidate) {
                    safe = candidate;
                } else {
                    velocity[axis] = 0.0;
                }
            }
            let mut rotated = safe;
            rotated.rotation = proposed.rotation;
            if legal(world, terrain, &g.shape, &rotated) {
                safe = rotated;
            } else {
                body.set_angvel(0.0, true);
            }
            body.set_position(safe, true);
            body.set_linvel(velocity, true);
        }
        publish(
            organism,
            body.position(),
            body.linvel().cap_magnitude(MAX_SPEED),
            body.angvel().clamp(-MAX_ANGULAR_SPEED, MAX_ANGULAR_SPEED),
        );
    }
}

fn antenna_points(o: &OrganismInstance, id: uuid::Uuid, pending: Option<[f64;2]>) -> Option<(Point<f64>, Point<f64>)> {
    let part = o.composition.components.get(&id)?;
    let state = o.component_states.get(&id)?;
    if part.component.as_str() != "antenna_organ_1" || state.durability == 0 {return None;}
    let [angle,length] = pending.or(state.antenna).unwrap_or([0., 2.]);
    let theta = (f64::from(part.placement.rotation_mdeg)/1000. + angle).to_radians();
    let base = local_position(part,o);
    let p = pose(o);
    Some((p * Point::from(base), p * Point::from(base + vector![theta.cos(),theta.sin()] * length)))
}

// One sparse broad phase per immutable pose snapshot. Keep UUID order for AI results.
#[derive(Default)]
pub(crate) struct OrganismSpatialIndex {
    cells: std::collections::HashMap<(i64, i64), Vec<uuid::Uuid>>,
}

impl OrganismSpatialIndex {
    fn cells_for(a: Point<f64>, b: Point<f64>, pad: f64) -> impl Iterator<Item = (i64, i64)> {
        let cell = |v: f64| (v / 64.0).floor() as i64;
        let xs = cell(a.x.min(b.x) - pad)..=cell(a.x.max(b.x) + pad);
        let ys = cell(a.y.min(b.y) - pad)..=cell(a.y.max(b.y) + pad);
        xs.flat_map(move |x| ys.clone().map(move |y| (x, y)))
    }

    pub(super) fn build(world: &World) -> Self {
        let mut index = Self::default();
        for o in world.organisms.values() {
            let transform = pose(o);
            for body in o.composition.components.values() {
                let size = body.placement.size;
                if body.placement.host_body.is_some() || size.width_px == 0 {
                    continue;
                }
                // A circumscribed square covers the capsule at any rotation.
                let center = transform * Point::from(local_position(body, o));
                let radius = f64::from(size.length_px.max(size.width_px)) / 2.0;
                for cell in Self::cells_for(center, center, radius) {
                    let ids = index.cells.entry(cell).or_default();
                    if ids.last() != Some(&o.id) {
                        ids.push(o.id);
                    }
                }
            }
        }
        index
    }

    fn nearby<'a>(&self, world: &'a World, a: Point<f64>, b: Point<f64>, pad: f64)
        -> impl Iterator<Item = &'a OrganismInstance> + use<'a>
    {
        let mut ids = std::collections::BTreeSet::new();
        for cell in Self::cells_for(a, b, pad) {
            if let Some(bucket) = self.cells.get(&cell) {
                ids.extend(bucket.iter().copied());
            }
        }
        ids.into_iter().map(move |id| &world.organisms[&id])
    }
}

// Antennae are retractable sensors, not rigid colliders. Retract before
// changing direction, then sweep the entire tip along the new shaft.
fn resolved_antenna(
    index: &OrganismSpatialIndex,
    o: &OrganismInstance,
    world: &World,
    terrain: &mut TickTerrain<'_>,
    id: uuid::Uuid,
    pending: Option<[f64; 2]>,
) -> Option<[f64; 2]> {
    use rapier2d_f64::parry::query::{cast_shapes, ShapeCastOptions};
    let part = o.composition.components.get(&id)?;
    let state = o.component_states.get(&id)?;
    let [angle, requested] = pending.or(state.antenna).unwrap_or([0., 2.]);
    let (base, end) = antenna_points(o, id, Some([angle, requested]))?;
    let Some(dir) = (end - base).try_normalize(1e-9) else {
        return Some([angle, 0.]);
    };
    let mut length = requested;
    let tip = Ball::new(2.5);
    let start = Isometry::translation(base.x, base.y);
    let mut limit = |at: &Isometry<f64>, shape: &dyn Shape| {
        if length <= 0.0 { return; }
        match cast_shapes(&start, &dir, &tip, at, &Vector::zeros(), shape,
                          ShapeCastOptions::with_max_time_of_impact(length)) {
            Ok(Some(hit)) => length = (hit.time_of_impact - 0.01).max(0.0),
            Ok(None) => {}
            Err(_) => length = 0.0,
        }
    };
    let tile = Cuboid::new(vector![0.5, 0.5]);
    for y in ((base.y.min(end.y)-2.5).floor() as i32)..=((base.y.max(end.y)+2.5).floor() as i32) {
        for x in ((base.x.min(end.x)-2.5).floor() as i32)..=((base.x.max(end.x)+2.5).floor() as i32) {
            let center = vector![f64::from(x)+0.5, f64::from(y)+0.5];
            let delta = center - base.coords;
            if (delta - dir * delta.dot(&dir).clamp(0., requested)).norm_squared() <= 10.30
                && terrain.blocked(world, x, y) {
                limit(&Isometry::new(center, 0.), &tile);
            }
        }
    }
    // The host is convex and the allowed +/-60 degrees point outward.
    // Exempt only that mounting body, not other bodies in the same organism.
    for other in std::iter::once(o).chain(index.nearby(world, base, end, 2.5).filter(|v| v.id != o.id)) {
        let p = pose(other);
        for body in other.composition.components.values() {
            let size = body.placement.size;
            if body.placement.host_body.is_some() || size.width_px == 0
                || (other.id == o.id && Some(body.id) == part.placement.host_body) {
                continue;
            }
            let at = p * Isometry::new(local_position(body, other),
                (f64::from(body.placement.rotation_mdeg)/1000.).to_radians());
            let half = f64::from(size.length_px.saturating_sub(size.width_px))/2.;
            let shape = Capsule::new_x(half, f64::from(size.width_px)/2.);
            limit(&at, &shape);
        }
    }
    Some([angle, length])
}

// Resolve against all final body poses, before publishing the replay frame.
pub(crate) fn resolve_antennae(world: &mut World, terrain: &mut TickTerrain<'_>) {
    let index = std::sync::OnceLock::new();
    let mut changes = Vec::new();
    for o in world.organisms.values() {
        for part in o.composition.components.values() {
            if part.component.as_str() == "antenna_organ_1" {
                if let Some(value) = resolved_antenna(
                    index.get_or_init(|| OrganismSpatialIndex::build(world)),
                    o, world, terrain, part.id, None,
                ) {
                    changes.push((o.id, part.id, value));
                }
            }
        }
    }
    for (owner, id, value) in changes {
        if let Some(state) = world.organisms.get_mut(&owner).and_then(|o| o.component_states.get_mut(&id)) {
            state.antenna = Some(value);
        }
    }
}

fn touches(o: &OrganismInstance, shape: &SharedShape) -> bool {
    geometry(o).is_some_and(|g| contact(&Isometry::identity(),shape.as_ref(),&pose(o),g.shape.as_ref(),0.)
        .is_ok_and(|hit| hit.is_some()))
}

#[derive(Deserialize)]
#[serde(default)]
pub(super) struct SenseFields {
    matter: bool,
    tiles: bool,
    organisms: bool,
}

impl Default for SenseFields {
    fn default() -> Self {
        Self { matter: true, tiles: true, organisms: true }
    }
}

pub(super) fn sense(
    index: &OrganismSpatialIndex,
    o: &OrganismInstance,
    world: &World,
    terrains: &TerrainRegistry,
    id: uuid::Uuid,
    pending: Option<[f64; 2]>,
    fields: SenseFields,
) -> Option<serde_json::Value> {
    use serde_json::json;
    let actual = resolved_antenna(index, o, world, &mut TickTerrain::new(terrains), id, pending)?;
    let (_, tip) = antenna_points(o, id, Some(actual))?;
    let mut data = json!({"tip": {"x": tip.x, "y": tip.y}});
    if fields.matter || fields.tiles {
        let mut tiles = Vec::new();
        let mut samples = Vec::with_capacity(if fields.matter { 709 } else { 0 });
        for dy in -15..=15 {
            for dx in -15..=15 {
                let x = (tip.x.round() as i32).saturating_add(dx);
                let y = (tip.y.round() as i32).saturating_add(dy);
                if (f64::from(x)-tip.x).powi(2) + (f64::from(y)-tip.y).powi(2) > 225. {
                    continue;
                }
                let pos = MapPosition { x, y };
                let (terrain, g) = world.terrain_sample(pos);
                if fields.matter {
                    samples.push((pos, terrain.as_str() == "grassland", g));
                }
                if fields.tiles {
                    tiles.push(json!({"x":x,"y":y,"terrain":terrain,"height":g.height,
                        "temperature":g.temperature,"moisture":g.moisture,"nutrients":g.nutrients}));
                }
            }
        }
        if fields.matter {
            data["matter_mg"] = json!(world.matter.sum_samples(&samples));
        }
        if fields.tiles {
            data["tiles"] = serde_json::Value::Array(tiles);
        }
    }
    if fields.organisms {
        let disk = SharedShape::compound(vec![(Isometry::translation(tip.x, tip.y), SharedShape::ball(15.))]);
        data["organisms"] = serde_json::Value::Array(index.nearby(world, tip, tip, 15.)
            .filter(|other| other.id != o.id && touches(other, &disk))
            .map(|other| json!({"id":other.id,"name":other.name,"position":other.position}))
            .collect());
    }
    Some(json!({"data": data}))
}

// Contact geometry is independent of any future damage rules.
#[allow(dead_code)]
fn antenna_shape(o: &OrganismInstance, id: uuid::Uuid) -> Option<SharedShape> {
    let (base, tip) = antenna_points(o, id, None)?;
    Some(SharedShape::compound(vec![
        (Isometry::identity(), SharedShape::capsule(base, tip, 1.0)),
        (Isometry::translation(tip.x, tip.y), SharedShape::ball(2.5)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        BiologicalOrganism, OrganismProgramId, WorldGeneratorEditor,
        create_default_component_registry, create_default_terrain_registry,
        organism_component::ComponentCommand,
    };

    #[test]
    fn incremental_scan_matches_full_rectangle_difference() {
        let scan = ScanRect { left: -2, right: 2, top: -3, bottom: 3 };
        for dx in -6..=6 {
            for dy in -8..=8 {
                let old = ScanRect {
                    left: dx - 2, right: dx + 2, top: dy - 3, bottom: dy + 3,
                };
                let mut actual = Vec::new();
                scan.visit_new(Some(old), |x, y| actual.push((x, y)));
                let mut expected = Vec::new();
                for y in -3..=3 {
                    for x in -2..=2 {
                        if !(old.left..=old.right).contains(&x) || !(old.top..=old.bottom).contains(&y) {
                            expected.push((x, y));
                        }
                    }
                }
                assert_eq!(actual, expected);
            }
        }
    }

    fn creature(offset_x: i32) -> OrganismInstance {
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let jet = model.add_component("jet_organ_1", &registry).unwrap();
        model.connect(root, jet, &registry).unwrap();
        let mut organism =
            OrganismInstance::from_model(model.id, 7, "test".into(), model, &registry).unwrap();
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .non_gas_contents_mg
            .insert(
                crate::domain::element::ElementId::new("water").unwrap(),
                2000.0,
            );
        let part = organism.composition.components.get_mut(&jet).unwrap();
        part.placement.position = Some(MapPosition {
            x: offset_x,
            y: -20,
        });
        part.placement.rotation_mdeg = 270_000;
        organism.ai.pending_commands.push(ComponentCommand {
            component_id: jet,
            action: ComponentAction::Jet {
                material: "water".into(),
                rate_mg_per_tick: 200.0,
                angle_deg: 0.0,
            },
        });
        organism
    }

    fn flat(terrain: &str) -> (World, TerrainRegistry) {
        let terrains = create_default_terrain_registry().unwrap();
        let world = WorldGeneratorEditor::new(&terrains, terrain)
            .unwrap()
            .build();
        (world, terrains)
    }

    #[test]
    fn region_motion_matches_ordered_steps_across_boundaries() {
        let (mut world, terrains) = flat("grassland");
        for i in -20..20 {
            let mut body = creature(i % 4);
            if i == 0 {
                // One body spans multiple smaller neighbors and cache pages.
                let hull = body.composition.components.values_mut()
                    .find(|part| part.placement.host_body.is_none()).unwrap();
                hull.placement.size.length_px = 400;
                assert!(geometry(&body).unwrap().radius >= 200.0);
            }
            body.position = MapPosition { x: i * 31, y: (i % 3) * 32 };
            world.organisms.insert(body.id, body);
        }
        let mut pages = TerrainPages::default();
        for _ in 0..2 {
            let mut ordered = world.clone();
            let mut regional = world.clone();
            let mut a = world.matter.clone();
            let mut b = a.clone();
            a.advance_tick();
            b.advance_tick();
            let mut serial = TickTerrain::new(&terrains);
            for organism in ordered.organisms.values_mut() {
                advance_cached(organism, &world, &mut serial, &mut a);
            }
            let shared = TickTerrain::cached(&terrains, &mut pages, &world);
            advance_regions(&mut regional, &world, &shared, &mut b);
            assert_eq!(ordered.organisms, regional.organisms);
            // Each independent run allocates fresh launch UUIDs. Normalize
            // those only, checking the cloud-to-journal association first.
            for (expected, actual) in a.ejecta.iter().zip(&mut b.ejecta) {
                let launch = b.records.iter_mut()
                    .filter_map(|r| r.launch.as_mut())
                    .find(|l| l.id == actual.id).unwrap();
                actual.id = expected.id;
                launch.id = expected.id;
            }
            assert_eq!(a, b);
            regional.matter = b;
            regional.tick += 1;
            world = regional;
        }
    }

    #[test]
    fn antenna_index_covers_negative_boundaries_and_deduplicates() {
        let (mut world, _) = flat("grassland");
        let mut near = creature(0);
        near.position = MapPosition { x: -65, y: 0 };
        let id = near.id;
        world.organisms.insert(id, near);
        let mut far = creature(0);
        far.position.x = 5000;
        world.organisms.insert(far.id, far);
        let index = OrganismSpatialIndex::build(&world);
        let tip = Point::new(-63., 1.);
        for radius in [0.0, 15.0] {
            let ids: Vec<_> = index.nearby(&world, tip, tip, radius).map(|o| o.id).collect();
            assert_eq!(ids, vec![id]);
        }
    }

    #[test]
    fn antenna_sweep_stops_at_thin_wall_and_matches_sense() {
        let terrains = create_default_terrain_registry().unwrap();
        let mut editor = WorldGeneratorEditor::new(&terrains, "grassland").unwrap();
        editor.fill_rectangle(MapPosition { x: -100, y: -41 }, 200, 1, "wall").unwrap();
        let mut world = editor.build();
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let id = model.add_component("antenna_organ_1", &registry).unwrap();
        model.connect(root, id, &registry).unwrap();
        let mut o = OrganismInstance::from_model(model.id, 7, "wall".into(), model, &registry).unwrap();
        let owner = o.id;
        let part = o.composition.components.get_mut(&id).unwrap();
        part.placement.position = Some(MapPosition { x: 0, y: -20 });
        part.placement.rotation_mdeg = 270_000;
        let request = [0., 40.];
        let preview = sense(&OrganismSpatialIndex::build(&world), &o, &world, &terrains, id, Some(request), SenseFields::default()).unwrap();
        o.component_states.get_mut(&id).unwrap().antenna = Some(request);
        world.organisms.insert(owner, o);
        resolve_antennae(&mut world, &mut TickTerrain::new(&terrains));
        let o = &world.organisms[&owner];
        let (_, tip) = antenna_points(o, id, None).unwrap();
        assert!((tip.y + 37.5).abs() < 0.02);
        assert!((preview["data"]["tip"]["y"].as_f64().unwrap() - tip.y).abs() < 1e-6);
        assert_eq!(resolved_antenna(&OrganismSpatialIndex::build(&world), o, &world, &mut TickTerrain::new(&terrains), id, Some([60., 10.])), Some([60., 10.]));
        // The body can move independently and push the probe fully in.
        world.organisms.get_mut(&owner).unwrap().position.y = -19;
        resolve_antennae(&mut world, &mut TickTerrain::new(&terrains));
        assert_eq!(world.organisms[&owner].component_states[&id].antenna, Some([0., 0.]));
    }

    #[test]
    fn antenna_contact_preserves_durability() {
        let (mut world, terrains) = flat("grassland");
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let id = model.add_component("antenna_organ_1", &registry).unwrap();
        model.connect(root, id, &registry).unwrap();
        let mut o = OrganismInstance::from_model(model.id, 7, "probe".into(), model, &registry).unwrap();
        o.ai.pending_commands.push(ComponentCommand {
            component_id: id,
            action: ComponentAction::MoveAntenna {angle_deg: 30., length_px: 40.},
        });
        let (_, tip) = antenna_points(&o,id,Some([30.,40.])).unwrap();
        let mut other = creature(0);
        other.position = MapPosition {x: tip.x.round() as i32, y: tip.y.round() as i32};
        world.organisms.insert(other.id, other);
        advance(&mut o, &world, &terrains);
        world.organisms.insert(o.id, o.clone());
        resolve_antennae(&mut world, &mut TickTerrain::new(&terrains));
        let o = &world.organisms[&o.id];
        let [angle, length] = o.component_states[&id].antenna.unwrap();
        assert_eq!(angle, 30.);
        assert!(length > 0. && length < 40.);
        let probe = antenna_shape(&o, id).unwrap();
        assert!(!world.organisms.values().any(|other| other.id != o.id && touches(other, &probe)));
        assert_eq!(o.component_states[&id].durability, 5);
        assert_eq!(o.component_states[&root].durability, 100);
    }

    #[test]
    fn jet_consumes_material_and_ejects_actual_mass_with_angle_steps() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(0);
        let root = organism.composition.root_body.unwrap();
        let water = crate::domain::element::ElementId::new("water").unwrap();
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .non_gas_contents_mg
            .insert(water.clone(), 25.0);
        organism.ai.pending_commands[0].action = ComponentAction::Jet {
            material: "water".into(),
            rate_mg_per_tick: 200.0,
            angle_deg: 2.6,
        };
        let center = geometry(&organism).unwrap().mass.local_com;
        let mut matter = world.matter.clone();
        let drive = execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        assert!((drive.force.norm() - 200.0).abs() < 1e-8);
        assert!((drive.force.x / drive.force.y + 3.0_f64.to_radians().tan()).abs() < 1e-8);
        assert!(
            !organism.component_states[&root]
                .container
                .non_gas_contents_mg
                .contains_key(&water)
        );
        assert_eq!(matter.records.len(), 1);
        assert_eq!(matter.records[0].added_mg[&water], 25.0);
        assert_eq!(matter.ejecta.len(), 1);
        assert_eq!(matter.ejecta[0].amounts_mg[&water], 25.0);
        let velocity = vector![matter.ejecta[0].velocity_x, matter.ejecta[0].velocity_y];
        assert!((velocity.norm() - EJECTA_SPEED_PX_PER_SECOND).abs() < 1e-8);
        assert!(velocity.dot(&drive.force) < 0.0);
        assert_eq!(
            matter.records[0].source.as_ref().unwrap().organism_id,
            organism.id
        );
        assert_eq!(
            matter.records[0].source.as_ref().unwrap().component_id,
            organism.ai.pending_commands[0].component_id
        );
        let energy = organism.component_states[&root].energy_mj;
        assert_eq!(
            execute_with_matter(&mut organism, center, &world, &terrains, &mut matter)
                .force
                .norm(),
            0.0
        );
        assert_eq!(organism.component_states[&root].energy_mj, energy - 5);
        assert_eq!(matter.records.len(), 1);
        let restored: OrganismInstance =
            serde_json::from_slice(&serde_json::to_vec(&organism).unwrap()).unwrap();
        assert_eq!(restored, organism);
    }

    #[test]
    fn gas_jet_empties_seven_microlitres_without_rounding_loss() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(10);
        let root = organism.composition.root_body.unwrap();
        let oxygen = crate::domain::element::ElementId::new("oxygen").unwrap();
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_contents_ul
            .insert(oxygen.clone(), 7);
        organism.ai.pending_commands[0].action = ComponentAction::JetInPlace {
            material: "oxygen".into(),
            rate_mg_per_tick: 31.0,
        };
        let center = geometry(&organism).unwrap().mass.local_com;
        let mut matter = crate::domain::world::WorldMatter::default();
        execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        assert!(
            !organism.component_states[&root]
                .container
                .gas_contents_ul
                .contains_key(&oxygen)
        );
        assert_eq!(matter.records[0].gas_added_ul[&oxygen], 7);
    }

    #[test]
    fn in_place_discharge_has_no_thrust_or_material_velocity_even_when_moving() {
        let (world, terrains) = flat("grassland");
        for material in ["water", "oxygen"] {
            let mut organism = creature(10);
            let root = organism.composition.root_body.unwrap();
            let id = crate::domain::element::ElementId::new(material).unwrap();
            organism
                .component_states
                .get_mut(&root)
                .unwrap()
                .container
                .gas_contents_ul
                .insert(id.clone(), if material == "oxygen" { 10_000 } else { 0 });
            organism.motion = Some(MotionState {
                velocity_x: 12.0,
                velocity_y: -7.0,
                angular_velocity: 0.5,
                ..Default::default()
            });
            organism.ai.pending_commands[0].action = ComponentAction::JetInPlace {
                material: material.into(),
                rate_mg_per_tick: 31.0,
            };
            let center = geometry(&organism).unwrap().mass.local_com;
            let motion = organism.motion.clone();
            let energy = organism.component_states[&root].energy_mj;
            let jet = organism.ai.pending_commands[0].component_id;
            let outlet = pose(&organism)
                * Point::from(local_position(
                    &organism.composition.components[&jet],
                    &organism,
                ));
            let mut matter = world.matter.clone();
            let drive = execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
            assert_eq!(drive.force, Vector::zeros());
            assert_eq!(drive.torque, 0.0);
            assert_eq!(organism.motion, motion);
            assert!(organism.component_states[&root].energy_mj < energy - 5);
            assert_eq!(matter.records.len(), 1);
            if material == "water" {
                let cloud = &matter.ejecta[0];
                assert_eq!(cloud.amounts_mg[&id], 20.0);
                assert_eq!([cloud.velocity_x, cloud.velocity_y], [0.0, 0.0]);
                assert_eq!([cloud.x, cloud.y], [outlet.x, outlet.y]);
                assert_eq!(
                    organism.component_states[&root]
                        .container
                        .non_gas_contents_mg[&id],
                    1980.0
                );
                matter.advance_tick();
                assert_eq!(
                    [matter.ejecta[0].x, matter.ejecta[0].y],
                    [outlet.x, outlet.y]
                );
                assert!(matter.ejecta[0].radius_px > 0.0);
                assert_eq!(matter.ejecta[0].amounts_mg[&id], 18.0);
            } else {
                assert!(matter.ejecta.is_empty());
                assert!(organism.component_states[&root].container.gas_contents_ul[&id] < 10_000);
                assert!(!matter.records[0].gas_added_ul.is_empty());
            }
        }
    }

    #[test]
    fn ejecta_inherits_translation_rotation_and_world_facing() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(10);
        organism.motion = Some(MotionState {
            angle_rad: std::f64::consts::FRAC_PI_2,
            velocity_x: 12.0,
            velocity_y: -7.0,
            angular_velocity: 0.5,
            ..Default::default()
        });
        let center = geometry(&organism).unwrap().mass.local_com;
        let jet = organism.ai.pending_commands[0].component_id;
        let part = &organism.composition.components[&jet];
        let outlet = pose(&organism) * Point::from(local_position(part, &organism));
        let offset = pose(&organism).rotation * (local_position(part, &organism) - center.coords);
        let expected = vector![40.0 + 12.0 - 0.5 * offset.y, -7.0 + 0.5 * offset.x];
        let mut matter = world.matter.clone();
        execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        let cloud = &matter.ejecta[0];
        assert!((cloud.x - outlet.x).abs() < 1e-8);
        assert!((cloud.y - outlet.y).abs() < 1e-8);
        assert!((cloud.velocity_x - expected.x).abs() < 1e-8);
        assert!((cloud.velocity_y - expected.y).abs() < 1e-8);
    }

    #[test]
    fn gas_jet_respects_volume_and_energy_limits_without_world_deposit() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(0);
        let root = organism.composition.root_body.unwrap();
        let oxygen = crate::domain::element::ElementId::new("oxygen").unwrap();
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_contents_ul
            .insert(oxygen.clone(), 10000);
        organism.ai.pending_commands[0].action = ComponentAction::Jet {
            material: "oxygen".into(),
            rate_mg_per_tick: 200.0,
            angle_deg: -5.0,
        };
        let center = geometry(&organism).unwrap().mass.local_com;
        let mut matter = world.matter.clone();
        let drive = execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        assert!(matter.ejecta.is_empty());
        let remaining = organism.component_states[&root].container.gas_contents_ul[&oxygen];
        assert_eq!(remaining, 8000);
        assert!(
            (drive.force.norm() - (10000 - remaining) as f64 / 1000.0 * 1.429 * THRUST_PER_MG)
                .abs()
                < 1e-8
        );
        assert_eq!(matter.records.len(), 1);
        assert_eq!(matter.records[0].gas_added_ul[&oxygen], 10000 - remaining);
        let mut partial = organism.clone();
        partial
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_contents_ul
            .insert(oxygen.clone(), 2024);
        execute(&mut partial, center, &world, &terrains);
        assert_eq!(
            partial.component_states[&root].container.gas_contents_ul[&oxygen],
            24
        );
        assert!(matter.records[0].added_mg.is_empty());
        assert_eq!(matter.records[0].expires_at_tick, Some(matter.tick));
        assert_eq!(
            matter.at(&world, matter.records[0].center),
            world.matter.at(&world, matter.records[0].center)
        );
        organism.component_states.get_mut(&root).unwrap().energy_mj = 5;
        assert_eq!(
            execute_with_matter(&mut organism, center, &world, &terrains, &mut matter)
                .force
                .norm(),
            0.0
        );
        assert_eq!(
            organism.component_states[&root].container.gas_contents_ul[&oxygen],
            remaining
        );
    }

    #[test]
    fn solid_absorption_conserves_world_and_container_mass_with_capacity_limits() {
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let organ = model
            .add_component("absorption_organ_1", &registry)
            .unwrap();
        model.connect(root, organ, &registry).unwrap();
        let mut organism =
            OrganismInstance::from_model(model.id, 7, "solid".into(), model, &registry).unwrap();
        organism.ai.pending_commands.push(ComponentCommand {
            component_id: organ,
            action: ComponentAction::AbsorbMatter {
                rate_mg_per_tick: 13.25,
            },
        });
        let (world, terrains) = flat("grassland");
        let center = geometry(&organism).unwrap().mass.local_com;
        let mut matter = world.matter.clone();
        execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        let contents = &organism.component_states[&root]
            .container
            .non_gas_contents_mg;
        assert!((contents.values().sum::<f64>() - 10.0).abs() < 1e-9);
        assert!(
            (contents[&crate::domain::element::ElementId::new("cellulose").unwrap()] - 6.0).abs()
                < 1e-9
        );
        let record = &matter.records[0];
        assert_eq!(record.radius_px, 5);
        assert_eq!(record.cell_count, 81);
        assert!((record.absorbed_mg.values().sum::<f64>() - 10.0).abs() < 1e-9);
        let remaining = matter
            .area(&world, record.center, 5)
            .unwrap()
            .total_mg
            .values()
            .sum::<f64>();
        assert!((remaining - 22.4).abs() < 1e-9);
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .non_gas_capacity_mg = 11;
        execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        assert!(
            (organism.component_states[&root]
                .container
                .non_gas_contents_mg
                .values()
                .sum::<f64>()
                - 11.0)
                .abs()
                < 1e-9
        );
        assert!((matter.records[1].absorbed_mg.values().sum::<f64>() - 1.0).abs() < 1e-9);
        execute_with_matter(&mut organism, center, &world, &terrains, &mut matter);
        assert_eq!(matter.records.len(), 2);
        let (empty, _) = flat("wasteland");
        let mut empty_matter = empty.matter.clone();
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .non_gas_capacity_mg = 2000;
        execute_with_matter(&mut organism, center, &empty, &terrains, &mut empty_matter);
        assert!(empty_matter.records.is_empty());
    }

    #[test]
    fn air_absorption_checks_terrain_capacity_energy_and_precision() {
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let organ = model
            .add_component("absorption_organ_1", &registry)
            .unwrap();
        model.connect(root, organ, &registry).unwrap();
        let mut organism =
            OrganismInstance::from_model(model.id, 7, "air".into(), model, &registry).unwrap();
        organism.ai.pending_commands.push(ComponentCommand {
            component_id: organ,
            action: ComponentAction::AbsorbAir {
                rate_ml_per_tick: 4.9,
            },
        });
        let (world, terrains) = flat("wasteland");
        let center = geometry(&organism).unwrap().mass.local_com;
        execute(&mut organism, center, &world, &terrains);
        let gas = &organism.component_states[&root].container.gas_contents_ul;
        assert_eq!(gas.values().sum::<u64>(), 4500);
        assert_eq!(
            gas[&crate::domain::element::ElementId::new("oxygen").unwrap()],
            945
        );
        assert_eq!(organism.component_states[&root].energy_mj, 992);
        let saved = serde_json::to_vec(&organism).unwrap();
        let restored: OrganismInstance = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored, organism);
        let (deep, _) = flat("deep_water");
        execute(&mut organism, center, &deep, &terrains);
        assert_eq!(
            organism.component_states[&root]
                .container
                .gas_contents_ul
                .values()
                .sum::<u64>(),
            4500
        );
        for step in 1..=100 {
            organism
                .component_states
                .get_mut(&root)
                .unwrap()
                .container
                .gas_capacity_ul = 4500 + step;
            execute(&mut organism, center, &world, &terrains);
            if step == 3 {
                assert_eq!(organism.component_states[&organ].oxygen_remainder, 63);
                organism = serde_json::from_slice(&serde_json::to_vec(&organism).unwrap()).unwrap();
            }
        }
        assert_eq!(
            organism.component_states[&root].container.gas_contents_ul
                [&crate::domain::element::ElementId::new("oxygen").unwrap()],
            966
        );
        assert_eq!(
            organism.component_states[&root]
                .container
                .gas_contents_ul
                .values()
                .sum::<u64>(),
            4600
        );
        let energy = organism.component_states[&root].energy_mj;
        execute(&mut organism, center, &world, &terrains);
        assert_eq!(organism.component_states[&root].energy_mj, energy - 3);
        // A damaged intake moves less than 1 µL: only the base cost applies.
        let mut damaged = organism.clone();
        let intake = damaged.component_states.get_mut(&organ).unwrap();
        intake.properties.max_durability = 10000;
        intake.durability = 1;
        damaged
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_capacity_ul = 20000;
        let before = damaged.component_states[&root].clone();
        let mut log = world.matter.clone();
        execute_with_matter(&mut damaged, center, &world, &terrains, &mut log);
        assert_eq!(
            damaged.component_states[&root].energy_mj,
            before.energy_mj - 3
        );
        assert_eq!(damaged.component_states[&root].container, before.container);
        assert!(log.records.is_empty());
        let mut almost_full = organism.clone();
        almost_full
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_capacity_ul = 5601;
        execute(&mut almost_full, center, &world, &terrains);
        assert_eq!(
            almost_full.component_states[&root]
                .container
                .gas_contents_ul
                .values()
                .sum::<u64>(),
            5601
        );
        organism
            .component_states
            .get_mut(&root)
            .unwrap()
            .container
            .gas_capacity_ul = 20000;
        organism.component_states.get_mut(&root).unwrap().energy_mj = 3;
        execute(&mut organism, center, &world, &terrains);
        assert_eq!(
            organism.component_states[&root]
                .container
                .gas_contents_ul
                .values()
                .sum::<u64>(),
            4600
        );
    }

    #[test]
    fn central_thrust_translates_and_off_center_thrust_rotates() {
        let (world, terrains) = flat("grassland");
        let mut straight = creature(0);
        advance(&mut straight, &world, &terrains);
        let m = straight.motion.as_ref().unwrap();
        assert!(m.y > 10.0 && m.velocity_y > 20.0, "{m:?}");
        assert!(m.angular_velocity.abs() < 1e-8 && m.x.abs() < 1e-8, "{m:?}");
        assert_eq!(
            straight.component_states[&straight.composition.root_body.unwrap()].energy_mj,
            985
        );
        let mut turning = creature(20);
        advance(&mut turning, &world, &terrains);
        assert!(turning.motion.as_ref().unwrap().angular_velocity > 0.1);
    }

    #[test]
    fn thrust_follows_world_rotation() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(0);
        organism.rotation_mdeg = 90_000;
        advance(&mut organism, &world, &terrains);
        let m = organism.motion.unwrap();
        assert!(m.velocity_x < -20.0 && m.velocity_y.abs() < 1e-8, "{m:?}");
    }

    #[test]
    fn empty_energy_coasts_and_swamp_slows_more() {
        let (grass, terrains) = flat("grassland");
        let mut a = creature(0);
        for state in a.component_states.values_mut() {
            state.energy_mj = 0;
        }
        a.motion = Some(MotionState {
            velocity_x: 30.0,
            angular_velocity: 1.0,
            ..Default::default()
        });
        let motion_on = |world: &World| {
            let mut organism = a.clone();
            advance(&mut organism, world, &terrains);
            organism.motion.unwrap()
        };
        let grass = motion_on(&grass);
        let pond = motion_on(&flat("pond").0);
        let swamp = motion_on(&flat("swamp").0);
        assert!(grass.x > pond.x && pond.x > swamp.x && swamp.x > 0.0);
        assert!(
            grass.velocity_x < 30.0
                && grass.velocity_x > pond.velocity_x
                && pond.velocity_x > swamp.velocity_x
        );
        assert!(
            grass.angular_velocity < 1.0
                && grass.angular_velocity > pond.angular_velocity
                && pond.angular_velocity > swamp.angular_velocity
        );
        for name in ["valley", "wetland"] {
            assert_eq!(motion_on(&flat(name).0).velocity_x, grass.velocity_x);
        }
    }

    #[test]
    fn precision_durability_and_energy_limit_effective_thrust() {
        let (world, terrains) = flat("grassland");
        let mut organism = creature(0);
        let jet = organism.ai.pending_commands[0].component_id;
        organism.ai.pending_commands[0].action = ComponentAction::Jet {
            material: "water".into(),
            rate_mg_per_tick: 31.0,
            angle_deg: 0.0,
        };
        organism.component_states.get_mut(&jet).unwrap().durability = 25;
        let g = geometry(&organism).unwrap();
        let drive = execute(&mut organism, g.mass.local_com, &world, &terrains);
        assert!((drive.force.y - 80.0).abs() < 1e-8);
        assert_eq!(
            organism.component_states[&organism.composition.root_body.unwrap()].energy_mj,
            994
        );
        organism.component_states.get_mut(&jet).unwrap().durability = 0;
        assert_eq!(
            execute(&mut organism, g.mass.local_com, &world, &terrains)
                .force
                .norm(),
            0.0
        );
        organism.component_states.get_mut(&jet).unwrap().durability = 50;
        organism
            .component_states
            .get_mut(&organism.composition.root_body.unwrap())
            .unwrap()
            .energy_mj = 5;
        assert_eq!(
            execute(&mut organism, g.mass.local_com, &world, &terrains)
                .force
                .norm(),
            0.0
        );
    }

    #[test]
    fn fast_body_cannot_cross_thin_wall_and_can_slide() {
        let terrains = create_default_terrain_registry().unwrap();
        let mut editor = WorldGeneratorEditor::new(&terrains, "grassland").unwrap();
        editor
            .fill_rectangle(MapPosition { x: 50, y: -200 }, 1, 400, "wall")
            .unwrap();
        let world = editor.build();
        let mut organism = creature(0);
        organism.ai.pending_commands.clear();
        organism.motion = Some(MotionState {
            velocity_x: 110.0,
            velocity_y: 35.0,
            ..Default::default()
        });
        advance(&mut organism, &world, &terrains);
        let m = organism.motion.as_ref().unwrap();
        assert!(m.x < 11.0 && m.y > 5.0, "{m:?}");
        assert!(legal(
            &world,
            &mut TickTerrain::new(&terrains),
            &geometry(&organism).unwrap().shape,
            &pose(&organism)
        ));
    }

    #[test]
    fn rotation_respects_wall_and_old_overlap_has_bounded_recovery() {
        let terrains = create_default_terrain_registry().unwrap();
        let mut editor = WorldGeneratorEditor::new(&terrains, "grassland").unwrap();
        editor
            .fill_rectangle(MapPosition { x: -100, y: 25 }, 200, 1, "wall")
            .unwrap();
        let world = editor.build();
        let mut organism = creature(0);
        organism.ai.pending_commands.clear();
        organism.motion = Some(MotionState {
            angular_velocity: 3.0,
            ..Default::default()
        });
        advance(&mut organism, &world, &terrains);
        assert!(legal(
            &world,
            &mut TickTerrain::new(&terrains),
            &geometry(&organism).unwrap().shape,
            &pose(&organism)
        ));
        organism.motion = None;
        organism.position.y = 25;
        assert!(place(&mut organism, &world, &terrains));
        let (wall, _) = flat("wall");
        assert!(!place(&mut organism, &wall, &terrains));
    }

    #[test]
    fn legacy_and_motion_saves_round_trip() {
        let original = creature(0);
        let mut value = serde_json::to_value(&original).unwrap();
        value.as_object_mut().unwrap().remove("motion");
        let mut restored: OrganismInstance = serde_json::from_value(value).unwrap();
        assert!(restored.motion.is_none());
        let (world, terrains) = flat("grassland");
        advance(&mut restored, &world, &terrains);
        let reloaded: OrganismInstance =
            serde_json::from_slice(&serde_json::to_vec(&restored).unwrap()).unwrap();
        assert_eq!(reloaded, restored);
    }
}
