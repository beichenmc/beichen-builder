//! Selection inspection and bulk-transform operations (`//count`, `//distr`,
//! `//stack`, `//move`) built over bounded `world.get-blocks` reads and paced
//! `RegionOp::SetBlocks` writes.

use std::collections::{BTreeMap, HashSet};

use crate::bindings::beichenmc::plugin::region_jobs::WeightedState;
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::geometry;
use crate::selection::{volume, Direction, Pos};

/// Hard cap on synchronous `world.get-blocks` reads so a single tick never
/// stalls or exhausts guest WASM memory.
pub const MAX_READ_BLOCKS: u64 = 100_000;

/// Effective read cap for inspection/stack/move operations.
pub fn effective_read_cap(config_max_blocks: u64) -> u64 {
    config_max_blocks.min(MAX_READ_BLOCKS)
}

/// Enumerate every block position in the inclusive box `min..=max` in `(y, z, x)` order.
pub fn box_positions(min: Pos, max: Pos, cap: u64) -> Result<Vec<Pos>, String> {
    let n = volume(min, max);
    if n > cap {
        return Err(format!("Too many blocks to read: {n} (max {cap})."));
    }
    let mut out = Vec::with_capacity(n as usize);
    for y in min.y..=max.y {
        for z in min.z..=max.z {
            for x in min.x..=max.x {
                out.push(Pos { x, y, z });
            }
        }
    }
    Ok(out)
}

/// Verify that `world.get-blocks` returned one loaded state per requested position.
pub fn validate_read_states(states: &[String], expected: usize) -> Result<(), String> {
    if states.len() != expected {
        return Err("Failed to read all blocks in the selection.".into());
    }
    if states.iter().any(String::is_empty) {
        return Err("Selection includes unloaded chunks or out-of-range blocks.".into());
    }
    Ok(())
}

/// Strip `[...]` block-state properties and normalize bare names to `minecraft:<name>`.
fn split_state(state: &str) -> (String, Vec<(&str, &str)>) {
    let (raw_name, raw_props) = match state.find('[') {
        Some(open) if state.ends_with(']') => (&state[..open], Some(&state[open + 1..state.len() - 1])),
        _ => (state, None),
    };
    let name = if raw_name.contains(':') {
        raw_name.to_string()
    } else {
        format!("minecraft:{raw_name}")
    };
    let props = match raw_props {
        Some(body) if !body.is_empty() => body.split(',').filter_map(|p| p.split_once('=')).collect(),
        _ => Vec::new(),
    };
    (name, props)
}

/// True for any vanilla air variant (`air`, `cave_air`, `void_air`).
pub fn is_air(state: &str) -> bool {
    let (name, _) = split_state(state);
    matches!(name.as_str(), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

/// True when `world_state` matches a single parsed mask entry (`stone`, `oak_log[axis=x]`).
pub fn matches_mask_entry(world_state: &str, mask_entry: &str) -> bool {
    let (w_name, w_props) = split_state(world_state);
    let (m_name, m_props) = split_state(mask_entry);
    if w_name != m_name {
        return false;
    }
    m_props.iter().all(|req| w_props.contains(req))
}

/// Count how many states in `states` match any entry in `mask`.
pub fn count_matching(states: &[String], mask: &[String]) -> u64 {
    states
        .iter()
        .filter(|s| mask.iter().any(|entry| matches_mask_entry(s, entry)))
        .count() as u64
}

/// Block distribution sorted descending by count, then ascending by name.
/// When `separate_states` is false, block-state properties (`[...]`) are stripped.
pub fn distribution(states: &[String], separate_states: bool) -> Vec<(String, u64)> {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for s in states {
        let key = if separate_states {
            s.clone()
        } else {
            s.split_once('[').map(|(n, _)| n).unwrap_or(s.as_str()).to_string()
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut entries: Vec<(String, u64)> = counts.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
}

/// Format the top `limit` distribution entries as chat lines.
pub fn format_distribution(entries: &[(String, u64)], total: u64, limit: usize) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("Block distribution ({total} block(s), {} type(s)):", entries.len()));
    let denom = total.max(1) as f64;
    for (name, count) in entries.iter().take(limit) {
        let pct = (*count as f64) * 100.0 / denom;
        lines.push(format!("  {count} ({pct:.1}%) {name}"));
    }
    if entries.len() > limit {
        lines.push(format!("  ... and {} more type(s).", entries.len() - limit));
    }
    lines
}

/// Build the `SetBlocks` list for `//stack <count> [direction] [-a]`.
/// Returns `(changes, (last_min, last_max))` where `last_*` is the bounding box
/// of the final stacked copy. Note: block-entity NBT is not copied (use `//copy`
/// / `//paste` when block-entity payloads must be preserved).
pub fn build_stack(
    min: Pos,
    max: Pos,
    positions: &[Pos],
    states: &[String],
    dir: Direction,
    count: i32,
    skip_air: bool,
    write_cap: u64,
) -> Result<(Vec<(BlockPos, String)>, (Pos, Pos)), String> {
    if count <= 0 {
        return Err("Stack count must be at least 1.".into());
    }
    let (ux, uy, uz) = dir.unit();
    let ex = max.x.checked_sub(min.x).and_then(|d| d.checked_add(1)).ok_or("Selection extent overflow.")?;
    let ey = max.y.checked_sub(min.y).and_then(|d| d.checked_add(1)).ok_or("Selection extent overflow.")?;
    let ez = max.z.checked_sub(min.z).and_then(|d| d.checked_add(1)).ok_or("Selection extent overflow.")?;
    let step_x = ux.checked_mul(ex).ok_or("Stack offset overflow.")?;
    let step_y = uy.checked_mul(ey).ok_or("Stack offset overflow.")?;
    let step_z = uz.checked_mul(ez).ok_or("Stack offset overflow.")?;

    let last_dx = step_x.checked_mul(count).ok_or("Stack offset overflow.")?;
    let last_dy = step_y.checked_mul(count).ok_or("Stack offset overflow.")?;
    let last_dz = step_z.checked_mul(count).ok_or("Stack offset overflow.")?;
    let shift_pos = |p: Pos, dx: i32, dy: i32, dz: i32| -> Result<Pos, String> {
        Ok(Pos {
            x: p.x.checked_add(dx).ok_or("Stack coordinate overflow.")?,
            y: p.y.checked_add(dy).ok_or("Stack coordinate overflow.")?,
            z: p.z.checked_add(dz).ok_or("Stack coordinate overflow.")?,
        })
    };
    let last_min = shift_pos(min, last_dx, last_dy, last_dz)?;
    let last_max = shift_pos(max, last_dx, last_dy, last_dz)?;

    let per_copy = if skip_air {
        states.iter().filter(|s| !is_air(s)).count() as u64
    } else {
        states.len() as u64
    };
    let total = per_copy.checked_mul(count as u64).unwrap_or(u64::MAX);
    if total > write_cap {
        return Err(format!("Too many blocks in stack: {total} (max {write_cap})."));
    }

    let mut out = Vec::with_capacity(total as usize);
    for copy_idx in 1..=count {
        let dx = step_x * copy_idx;
        let dy = step_y * copy_idx;
        let dz = step_z * copy_idx;
        for (pos, state) in positions.iter().zip(states.iter()) {
            if skip_air && is_air(state) {
                continue;
            }
            let target = shift_pos(*pos, dx, dy, dz)?;
            out.push((target.wit(), state.clone()));
        }
    }
    Ok((out, (last_min, last_max)))
}

/// Build the `SetBlocks` list for `//move <count> [direction] [-a] [leave-pattern]`.
/// Vacated source cells are filled with `leave_pattern` (typically `minecraft:air`)
/// and moved cells are written to `pos + dir * count` without duplicate coordinates.
pub fn build_move(
    min: Pos,
    max: Pos,
    positions: &[Pos],
    states: &[String],
    dir: Direction,
    count: i32,
    skip_air: bool,
    leave_pattern: &[WeightedState],
    seed: u64,
    write_cap: u64,
) -> Result<(Vec<(BlockPos, String)>, (Pos, Pos)), String> {
    if count <= 0 {
        return Err("Move distance must be at least 1.".into());
    }
    let (ux, uy, uz) = dir.unit();
    let dx = ux.checked_mul(count).ok_or("Move offset overflow.")?;
    let dy = uy.checked_mul(count).ok_or("Move offset overflow.")?;
    let dz = uz.checked_mul(count).ok_or("Move offset overflow.")?;
    let shift_pos = |p: Pos| -> Result<Pos, String> {
        Ok(Pos {
            x: p.x.checked_add(dx).ok_or("Move coordinate overflow.")?,
            y: p.y.checked_add(dy).ok_or("Move coordinate overflow.")?,
            z: p.z.checked_add(dz).ok_or("Move coordinate overflow.")?,
        })
    };
    let dest_min = shift_pos(min)?;
    let dest_max = shift_pos(max)?;

    let mut moved: Vec<(Pos, String)> = Vec::new();
    let mut overwritten: HashSet<(i32, i32, i32)> = HashSet::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if skip_air && is_air(state) {
            continue;
        }
        let target = shift_pos(*pos)?;
        overwritten.insert((target.x, target.y, target.z));
        moved.push((target, state.clone()));
    }

    let vacated: Vec<Pos> = positions
        .iter()
        .copied()
        .filter(|p| !overwritten.contains(&(p.x, p.y, p.z)))
        .collect();

    let total = (vacated.len() as u64).saturating_add(moved.len() as u64);
    if total > write_cap {
        return Err(format!("Too many blocks in move: {total} (max {write_cap})."));
    }

    let mut out = geometry::assign_pattern(vacated, leave_pattern, seed);
    out.reserve(moved.len());
    for (pos, state) in moved {
        out.push((pos.wit(), state));
    }
    Ok((out, (dest_min, dest_max)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_matching_and_count() {
        let states = vec![
            "minecraft:stone".to_string(),
            "minecraft:oak_stairs[facing=north,half=top]".to_string(),
            "minecraft:oak_stairs[facing=south,half=bottom]".to_string(),
            "minecraft:air".to_string(),
        ];
        assert_eq!(count_matching(&states, &["stone".into()]), 1);
        assert_eq!(count_matching(&states, &["minecraft:oak_stairs".into()]), 2);
        assert_eq!(count_matching(&states, &["oak_stairs[facing=north]".into()]), 1);
        assert_eq!(count_matching(&states, &["stone".into(), "air".into()]), 2);
        assert!(is_air("minecraft:cave_air"));
        assert!(!is_air("minecraft:stone"));
    }

    #[test]
    fn distribution_groups_or_separates_states() {
        let states = vec![
            "minecraft:stone".to_string(),
            "minecraft:oak_stairs[facing=north]".to_string(),
            "minecraft:oak_stairs[facing=south]".to_string(),
            "minecraft:stone".to_string(),
            "minecraft:stone".to_string(),
        ];
        let grouped = distribution(&states, false);
        assert_eq!(
            grouped,
            vec![("minecraft:stone".into(), 3), ("minecraft:oak_stairs".into(), 2)]
        );
        let separated = distribution(&states, true);
        assert_eq!(separated.len(), 3);
        assert_eq!(separated[0], ("minecraft:stone".into(), 3));

        let lines = format_distribution(&grouped, 5, 1);
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains("60.0%"));
        assert!(lines[2].contains("1 more type(s)"));
    }

    #[test]
    fn stack_repeats_selection_and_respects_skip_air() {
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 1, y: 0, z: 0 }; // width 2
        let positions = box_positions(min, max, 100).unwrap();
        let states = vec!["minecraft:stone".into(), "minecraft:air".into()];

        let (changes, (lmin, lmax)) =
            build_stack(min, max, &positions, &states, Direction::East, 2, false, 100).unwrap();
        assert_eq!(changes.len(), 4);
        assert_eq!(lmin, Pos { x: 4, y: 0, z: 0 });
        assert_eq!(lmax, Pos { x: 5, y: 0, z: 0 });
        assert_eq!(changes[0].0.x, 2);
        assert_eq!(changes[2].0.x, 4);

        let (no_air, _) =
            build_stack(min, max, &positions, &states, Direction::East, 2, true, 100).unwrap();
        assert_eq!(no_air.len(), 2);
        assert!(no_air.iter().all(|(_, s)| s == "minecraft:stone"));
    }

    #[test]
    fn move_handles_overlapping_regions_without_duplicates() {
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 2, y: 0, z: 0 }; // x = 0, 1, 2
        let positions = box_positions(min, max, 100).unwrap();
        let states = vec!["minecraft:stone".into(), "minecraft:dirt".into(), "minecraft:sand".into()];
        let leave = vec![WeightedState { weight: 1.0, state: "minecraft:air".into() }];

        // Move east by 1: x=0 becomes air; x=1..=3 become stone, dirt, sand.
        let (changes, (dmin, dmax)) =
            build_move(min, max, &positions, &states, Direction::East, 1, false, &leave, 1, 100).unwrap();
        assert_eq!((dmin, dmax), (Pos { x: 1, y: 0, z: 0 }, Pos { x: 3, y: 0, z: 0 }));
        assert_eq!(changes.len(), 4);
        let by_x: BTreeMap<i32, &str> = changes.iter().map(|(p, s)| (p.x, s.as_str())).collect();
        assert_eq!(by_x.len(), 4);
        assert_eq!(by_x[&0], "minecraft:air");
        assert_eq!(by_x[&1], "minecraft:stone");
        assert_eq!(by_x[&2], "minecraft:dirt");
        assert_eq!(by_x[&3], "minecraft:sand");
    }
}
