use crate::domain::{
    organism::{BiologicalOrganism, OrganismInstance},
    organism_component::{ComponentApi, ComponentProperties, builtin_component_api},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Serialize)]
struct StaticPart {
    id: Uuid,
    properties: ComponentProperties,
    api: ComponentApi,
    non_gas_capacity_mg: u64,
    gas_capacity_ul: u64,
}

#[derive(Serialize)]
pub(in crate::game) struct Layout {
    #[serde(skip)]
    pub id: Uuid,
    composition: BiologicalOrganism,
    parts: Vec<StaticPart>,
}

impl Layout {
    fn matches(&self, o: &OrganismInstance) -> bool {
        self.composition == o.composition
            && self.parts.len() == o.component_states.len()
            && self
                .parts
                .iter()
                .zip(&o.component_states)
                .all(|(p, (id, state))| {
                    p.id == *id
                        && p.properties == state.properties
                        && p.non_gas_capacity_mg == state.container.non_gas_capacity_mg
                        && p.gas_capacity_ul == state.container.gas_capacity_ul
                })
    }

    pub(super) fn current(slot: &Mutex<Option<Arc<Self>>>, o: &OrganismInstance) -> Arc<Self> {
        let mut cached = slot.lock().unwrap();
        if let Some(layout) = &*cached
            && layout.matches(o)
        {
            return layout.clone();
        }
        let parts = o
            .component_states
            .iter()
            .map(|(&id, state)| StaticPart {
                id,
                properties: state.properties.clone(),
                api: state.properties.api.clone().unwrap_or_else(|| {
                    builtin_component_api(o.composition.components[&id].component.as_str())
                }),
                non_gas_capacity_mg: state.container.non_gas_capacity_mg,
                gas_capacity_ul: state.container.gas_capacity_ul,
            })
            .collect();
        let layout = Arc::new(Self {
            id: Uuid::new_v4(),
            composition: o.composition.clone(),
            parts,
        });
        *cached = Some(layout.clone());
        layout
    }
}

// BTreeMap order is shared with Layout::parts. Never serialize AI history,
// reports, pending commands or a second copy of each component.
pub(super) fn dynamic_me(o: &OrganismInstance) -> Value {
    let states: Vec<_> = o
        .component_states
        .values()
        .map(|s| {
            let mut state = json!({
                "oxygen_remainder": s.oxygen_remainder,
                "reaction_energy_fraction": s.reaction_energy_fraction,
                "reaction_gas_fraction": s.reaction_gas_fraction,
                "durability": s.durability,
                "energy_mj": s.energy_mj,
                "container": {
                    "non_gas_contents_mg": s.container.non_gas_contents_mg,
                    "gas_contents_ul": s.container.gas_contents_ul,
                },
            });
            if let Some(antenna) = s.antenna {
                state["antenna"] = json!(antenna);
            }
            state
        })
        .collect();
    let mut me = json!({
        "id": o.id, "model_id": o.model_id, "owner_user_id": o.owner_user_id,
        "name": o.name, "position": o.position, "rotation_mdeg": o.rotation_mdeg,
        "rotation": f64::from(o.rotation_mdeg) / 1000.0,
    });
    if let Some(motion) = &o.motion {
        me["motion"] = json!(motion);
    }
    me["component_states"] = Value::Array(states);
    me
}
