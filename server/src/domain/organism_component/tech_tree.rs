use super::{ComponentRegistry, ComponentUnlockRule};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::LazyLock};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub id: String,
    name: String,
    name_en: String,
    description: String,
    description_en: String,
    icon: String,
    x: u16,
    y: u16,
    pub requires: Vec<String>,
    pub components: Vec<String>,
    pub unlock: ComponentUnlockRule,
}

pub static TECH_TREE: LazyLock<Vec<Pack>> = LazyLock::new(|| {
    let packs: Vec<Pack> =
        serde_json::from_str(include_str!("tech_tree.json")).expect("invalid tech_tree.json");
    let mut ids = BTreeSet::new();
    let mut components = BTreeSet::new();
    let mut positions = BTreeSet::new();
    for p in &packs {
        assert!(
            !p.id.is_empty() && ids.insert(&p.id),
            "duplicate or empty pack ID"
        );
        assert!(positions.insert((p.x, p.y)), "overlapping tech nodes");
        assert!(
            !p.components.is_empty() && p.components.iter().all(|c| components.insert(c)),
            "each component must belong to exactly one pack"
        );
        assert_eq!(p.unlock.default_unlocked, p.unlock.methods.is_empty());
        assert!(!p.unlock.default_unlocked || p.requires.is_empty());
        // Edges always point right, ruling out cycles.
        assert!(
            p.requires
                .iter()
                .all(|id| packs.iter().any(|q| q.id == *id && q.x < p.x)),
            "invalid dependency for {}",
            p.id
        );
    }
    packs
});

impl Pack {
    pub fn prerequisites(&self) -> Vec<String> {
        TECH_TREE
            .iter()
            .filter(|p| self.requires.contains(&p.id) && !p.unlock.default_unlocked)
            .flat_map(|p| p.components.iter().cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_packs_match_catalog_and_account_defaults() {
        let registry = super::super::create_default_component_registry().unwrap();
        let published = serde_json::to_value(&*TECH_TREE).unwrap();
        for (node, pack) in published.as_array().unwrap().iter().zip(TECH_TREE.iter()) {
            assert_eq!(node["id"], pack.id);
            for id in &pack.components {
                assert_eq!(registry.get(id).unwrap().unlock, pack.unlock);
            }
            if pack.unlock.default_unlocked {
                assert!(pack.prerequisites().is_empty());
            }
        }
    }
}

impl ComponentRegistry {
    pub(super) fn apply_tree(&mut self) {
        let mut total = 0;
        for pack in TECH_TREE.iter() {
            for id in &pack.components {
                self.set_unlock(id, pack.unlock.clone());
                total += 1;
            }
        }
        assert_eq!(total, self.len(), "component missing from tech_tree.json");
    }
}
