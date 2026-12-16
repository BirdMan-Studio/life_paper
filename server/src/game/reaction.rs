use crate::domain::{
    element::{
        ElementId, ElementRegistry,
        chemistry::{ReactionAmount, evaluate_reaction},
        create_default_element_registry,
    },
    organism::{ComponentState, OrganismInstance},
    organism_component::{ComponentAction, ComponentCommand},
};
use std::{collections::BTreeMap, sync::LazyLock};

static ELEMENTS: LazyLock<ElementRegistry> =
    LazyLock::new(|| create_default_element_registry().expect("builtin elements"));

pub(super) struct Plan {
    changes: Vec<(ElementId, bool, f64)>,
    energy: f64,
    progress: f64,
}

// Convert one normalized batch into native container units (mg or µL).
fn gas_density(id: &str) -> Option<f64> {
    Some(match id {
        "oxygen" => 1.429,
        "carbon_dioxide" => 1.977,
        "hydrogen" => 0.0899,
        "nitrogen" => 1.251,
        "ammonia" => 0.771,
        _ => return None,
    })
}

pub(super) fn plan(state: &ComponentState, action: &ComponentAction) -> Result<Plan, &'static str> {
    let ComponentAction::React {
        inputs,
        outputs,
        fraction,
    } = action
    else {
        return Err("expected reaction");
    };
    if state.durability == 0 || !(0.0..=1.0).contains(fraction) {
        return Err("inactive component or invalid fraction");
    }
    if inputs.keys().any(|k| outputs.contains_key(k)) {
        return Err("cancel common substances first");
    }
    let total = inputs.values().sum::<f64>();
    if !total.is_finite() || total <= 0.0 {
        return Err("invalid input mass");
    }
    let normalize = |side: &BTreeMap<String, f64>| {
        side.iter()
            .map(|(id, m)| ReactionAmount {
                substance: id.clone(),
                mass_mg: m / total,
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (normalize(inputs), normalize(outputs));
    let reaction = evaluate_reaction(&ELEMENTS, &a, &b)
        .map_err(|_| "unknown material, invalid mass or unbalanced reaction")?;
    let energy = reaction.organism_energy_delta_mj;
    let limit = if energy > 0.0 {
        -f64::from(state.properties.reaction_min_mj_per_tick)
    } else {
        f64::from(state.properties.reaction_max_mj_per_tick)
    };
    if limit <= 0.0 {
        return Err("component lacks reaction capacity");
    }
    let mut speed = 1.0_f64;
    let mut changes = Vec::new();
    for (side, sign) in [(&a, -1.0), (&b, 1.0)] {
        for item in side {
            if sign < 0.0 {
                speed = speed.min(
                    ELEMENTS
                        .get(&item.substance)
                        .unwrap()
                        .initial_processing_speed,
                );
            }
            let density = gas_density(&item.substance);
            let units = item.mass_mg * density.map_or(1.0, |d| 1000.0 / d);
            changes.push((
                ElementId::new(&item.substance).map_err(|_| "invalid ID")?,
                density.is_some(),
                sign * units,
            ));
        }
    }
    // Minimum processing cost: 1 mJ per mg, even for isomers.
    Ok(Plan {
        changes,
        energy,
        progress: limit * fraction * speed / reaction.reaction_energy_mj.abs().max(1.0),
    })
}

pub(super) fn settle(organism: &mut OrganismInstance, cmd: &ComponentCommand) {
    let Some(source) = organism.component_states.get(&cmd.component_id) else {
        return;
    };
    let Ok(plan) = plan(source, &cmd.action) else {
        return;
    };
    let part = &organism.composition.components[&cmd.component_id];
    let host = part.placement.host_body.unwrap_or(cmd.component_id);
    let Some(state) = organism
        .component_states
        .get_mut(&host)
        .filter(|s| s.durability > 0)
    else {
        return;
    };
    let c = &mut state.container;
    let stored = state.energy_mj as f64 + state.reaction_energy_fraction;
    let mut progress = plan.progress;
    if plan.energy > 0.0 {
        progress = progress.min((state.properties.energy_capacity_mj as f64 - stored) / plan.energy)
    } else if plan.energy < 0.0 {
        progress = progress.min(stored / -plan.energy)
    }
    let mut net = [0.0; 2];
    let mut updates = Vec::new();
    for (id, gas, delta) in plan.changes {
        let stock = if gas {
            c.gas_contents_ul.get(&id).copied().unwrap_or_default() as f64
                + state
                    .reaction_gas_fraction
                    .get(&id)
                    .copied()
                    .unwrap_or_default()
        } else {
            c.non_gas_contents_mg.get(&id).copied().unwrap_or_default()
        };
        if delta < 0.0 {
            progress = progress.min(stock / -delta)
        }
        net[gas as usize] += delta;
        updates.push((id, gas, stock, delta));
    }
    let free = [
        c.non_gas_capacity_mg as f64 - c.non_gas_contents_mg.values().sum::<f64>(),
        c.gas_capacity_ul as f64
            - c.gas_contents_ul.values().map(|v| *v as f64).sum::<f64>()
            - state.reaction_gas_fraction.values().sum::<f64>(),
    ];
    for i in 0..2 {
        if net[i] > 0.0 {
            progress = progress.min(free[i] / net[i])
        }
    }
    if progress <= 0.0 || !progress.is_finite() {
        return;
    }
    for (id, gas, stock, delta) in updates {
        let value = (stock + progress * delta).max(0.0);
        if gas {
            c.gas_contents_ul.insert(id.clone(), value.floor() as u64);
            state.reaction_gas_fraction.insert(id, value.fract());
        } else {
            c.non_gas_contents_mg.insert(id, value);
        }
    }
    let energy =
        (stored + progress * plan.energy).clamp(0.0, state.properties.energy_capacity_mj as f64);
    state.energy_mj = energy.floor() as u64;
    state.reaction_energy_fraction = energy.fract();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        create_default_component_registry,
        organism::{BiologicalOrganism, OrganismProgramId},
    };
    fn fixture() -> (OrganismInstance, ComponentCommand) {
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let root = model.add_component("small_body_1", &registry).unwrap();
        let organ = model
            .add_component("reaction_structure_1", &registry)
            .unwrap();
        model.connect(root, organ, &registry).unwrap();
        let mut o =
            OrganismInstance::from_model(model.id, 7, "test".into(), model, &registry).unwrap();
        let s = o.component_states.get_mut(&root).unwrap();
        s.energy_mj = 100;
        s.container
            .non_gas_contents_mg
            .insert(ElementId::new("monosaccharide").unwrap(), 30.0);
        s.container
            .gas_contents_ul
            .insert(ElementId::new("oxygen").unwrap(), 1000);
        (
            o,
            ComponentCommand {
                component_id: organ,
                action: ComponentAction::React {
                    inputs: [("monosaccharide".into(), 30.0), ("oxygen".into(), 32.0)].into(),
                    outputs: [("carbon_dioxide".into(), 44.0), ("water".into(), 18.0)].into(),
                    fraction: 0.1,
                },
            },
        )
    }

    #[test]
    fn reaction_round_trip() {
        let (mut o, mut cmd) = fixture();
        let root = o.composition.root_body.unwrap();
        settle(&mut o, &cmd);
        let s = &o.component_states[&root];
        let stored = s.energy_mj as f64 + s.reaction_energy_fraction;
        assert!((stored - (100.0 + 5.0 / 2.0)).abs() < 1e-9);
        let water = ElementId::new("water").unwrap();
        assert!((s.container.non_gas_contents_mg[&water] - 18.0 * 5.0 / 948.0).abs() < 1e-9);
        if let ComponentAction::React {
            inputs,
            outputs,
            fraction,
        } = &mut cmd.action
        {
            std::mem::swap(inputs, outputs);
            *fraction = 1.0;
        }
        settle(&mut o, &cmd);
        let s = &o.component_states[&root];
        assert!((s.energy_mj as f64 + s.reaction_energy_fraction - (stored - 5.0)).abs() < 1e-9);
        assert!(s.container.non_gas_contents_mg[&water] < 1e-9);
        let oxygen = ElementId::new("oxygen").unwrap();
        assert!(
            (s.container.gas_contents_ul[&oxygen] as f64 + s.reaction_gas_fraction[&oxygen]
                - 1000.0)
                .abs()
                < 1e-9
        );
    }
    #[test]
    fn reaction_full_energy_or_missing_input_blocks_all_changes() {
        let (mut o, cmd) = fixture();
        let root = o.composition.root_body.unwrap();
        for full in [true, false] {
            let s = o.component_states.get_mut(&root).unwrap();
            if full {
                s.energy_mj = s.properties.energy_capacity_mj;
            } else {
                s.energy_mj = 10;
                s.container.gas_contents_ul.clear();
            }
            let before = s.clone();
            settle(&mut o, &cmd);
            assert_eq!(o.component_states[&root], before);
        }
    }
}
