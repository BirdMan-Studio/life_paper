const fields = [
  ['max_durability', 'maxDurability', ''], ['damage_weight', 'damageWeight', ''],
  ['repair_weight', 'repairWeight', ''], ['mass_mg', 'mass', 'mg'],
  ['energy_capacity_mj', 'energyCapacity', 'mJ'], ['non_gas_capacity_mg', 'matterCapacity', 'mg'],
  ['gas_capacity_ul', 'gasCapacity', 'µL'], ['reaction_min_mj_per_tick', 'reactionMin', 'mJ/tick'],
  ['reaction_max_mj_per_tick', 'reactionMax', 'mJ/tick'], ['sensor_slots', 'sensorSlots', ''],
]

export function propertyRows(properties = {}, hasContainer = false) {
  const rows = []
  const hasReaction = properties.reaction_min_mj_per_tick !== 0 && properties.reaction_min_mj_per_tick != null
    || properties.reaction_max_mj_per_tick !== 0 && properties.reaction_max_mj_per_tick != null
  for (const [key, label, unit] of fields) {
    if (hasContainer && ['non_gas_capacity_mg', 'gas_capacity_ul'].includes(key)) continue
    if (key.startsWith('reaction_') && !hasReaction) continue
    if (!['max_durability', 'damage_weight', 'repair_weight'].includes(key) && !key.startsWith('reaction_') && !(properties[key] > 0)) continue
    if (properties[key] == null) continue
    const value = key === 'damage_weight' && properties[key] === 4294967295 ? '∞' : properties[key]
    rows.push({ label: 'inspector.' + label, value: unit ? value + ' ' + unit : String(value) })
  }
  return rows
}
