//! Selection inspection and bulk-transform operations (`//count`, `//distr`,
//! `//stack`, `//move`) built over bounded `world.get-blocks` reads and paced
//! `RegionOp::SetBlocks` writes.

use std::collections::{BTreeMap, HashSet, VecDeque};

use crate::bindings::beichenmc::plugin::region_jobs::ClipboardVolume;
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::geometry;
use crate::pattern::{GuestMask, Pattern};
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

/// True when `world_state` matches a guest-evaluated mask (supporting leading `!` negation).
pub fn matches_guest_mask(world_state: &str, mask: &GuestMask) -> bool {
    let matched = mask.entries.iter().any(|entry| matches_mask_entry(world_state, entry));
    if mask.negated { !matched } else { matched }
}

/// Filter `positions` to those whose corresponding block state in `states` matches `mask`.
pub fn filter_positions_by_mask(positions: Vec<Pos>, states: &[String], mask: &GuestMask) -> Vec<Pos> {
    positions
        .into_iter()
        .zip(states.iter())
        .filter_map(|(pos, state)| matches_guest_mask(state, mask).then_some(pos))
        .collect()
}

/// Count how many states in `states` match `mask`.
pub fn count_matching(states: &[String], mask: &GuestMask) -> u64 {
    states.iter().filter(|s| matches_guest_mask(s, mask)).count() as u64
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
    leave_pattern: &Pattern,
    clipboard: Option<&ClipboardVolume>,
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

    let mut out = geometry::apply_pattern(vacated, leave_pattern, min, seed, clipboard)?;
    out.reserve(moved.len());
    for (pos, state) in moved {
        out.push((pos.wit(), state));
    }
    Ok((out, (dest_min, dest_max)))
}

/// Maximum shell thickness accepted by `//hollow`.
pub const MAX_HOLLOW_THICKNESS: u32 = 32;

/// Maximum smoothing passes accepted by `//smooth` and `//brush smooth`.
pub const MAX_SMOOTH_ITERATIONS: u32 = 16;

/// Build the `SetBlocks` list for `//overlay <pattern>`.
/// For each `(x, z)` column in `min..=max`, places a pattern block directly above
/// the highest non-air block when that cell lies within the selection.
pub fn build_overlay(
    min: Pos,
    max: Pos,
    states: &[String],
    pattern: &Pattern,
    clipboard: Option<&ClipboardVolume>,
    seed: u64,
) -> Result<Vec<(BlockPos, String)>, String> {
    let w = (max.x as i64 - min.x as i64 + 1) as usize;
    let h = (max.y as i64 - min.y as i64 + 1) as usize;
    let l = (max.z as i64 - min.z as i64 + 1) as usize;
    let mut targets = Vec::new();
    for lz in 0..l {
        for lx in 0..w {
            for ly in (0..h).rev() {
                let idx = (ly * l + lz) * w + lx;
                if !is_air(&states[idx]) {
                    if ly + 1 < h {
                        targets.push(Pos {
                            x: min.x + lx as i32,
                            y: min.y + (ly + 1) as i32,
                            z: min.z + lz as i32,
                        });
                    }
                    break;
                }
            }
        }
    }
    geometry::apply_pattern(targets, pattern, min, seed, clipboard)
}

fn is_naturalizable(state: &str) -> bool {
    let (name, _) = split_state(state);
    matches!(
        name.as_str(),
        "minecraft:stone"
            | "minecraft:dirt"
            | "minecraft:grass_block"
            | "minecraft:cobblestone"
            | "minecraft:andesite"
            | "minecraft:diorite"
            | "minecraft:granite"
            | "minecraft:deepslate"
            | "minecraft:tuff"
            | "minecraft:coarse_dirt"
            | "minecraft:podzol"
            | "minecraft:mycelium"
    )
}

/// Build the `SetBlocks` list for `//naturalize`.
/// Scans each `(x, z)` column top-down, turning exposed natural stone/dirt layers
/// into 1 block of `grass_block`, 3 blocks of `dirt`, and `stone` below.
pub fn build_naturalize(min: Pos, max: Pos, states: &[String]) -> Vec<(BlockPos, String)> {
    let w = (max.x as i64 - min.x as i64 + 1) as usize;
    let h = (max.y as i64 - min.y as i64 + 1) as usize;
    let l = (max.z as i64 - min.z as i64 + 1) as usize;
    let mut out = Vec::new();
    for lz in 0..l {
        for lx in 0..w {
            let mut depth: u32 = 0;
            for ly in (0..h).rev() {
                let idx = (ly * l + lz) * w + lx;
                let state = &states[idx];
                if is_air(state) {
                    depth = 0;
                    continue;
                }
                if is_naturalizable(state) {
                    let target = match depth {
                        0 => "minecraft:grass_block",
                        1..=3 => "minecraft:dirt",
                        _ => "minecraft:stone",
                    };
                    if state != target {
                        out.push((
                            Pos { x: min.x + lx as i32, y: min.y + ly as i32, z: min.z + lz as i32 }.wit(),
                            target.to_string(),
                        ));
                    }
                }
                depth = depth.saturating_add(1);
            }
        }
    }
    out
}

/// Build the `SetBlocks` list for `//hollow [thickness] [pattern]`.
/// Preserves a `thickness`-block outer shell around air and the selection boundary,
/// replacing deeper interior non-air blocks with `pattern` (default `minecraft:air`).
pub fn build_hollow(
    min: Pos,
    max: Pos,
    states: &[String],
    thickness: u32,
    pattern: &Pattern,
    clipboard: Option<&ClipboardVolume>,
    seed: u64,
) -> Result<Vec<(BlockPos, String)>, String> {
    if thickness == 0 || thickness > MAX_HOLLOW_THICKNESS {
        return Err(format!("Hollow thickness must be between 1 and {MAX_HOLLOW_THICKNESS}."));
    }
    let w = (max.x as i64 - min.x as i64 + 1) as usize;
    let h = (max.y as i64 - min.y as i64 + 1) as usize;
    let l = (max.z as i64 - min.z as i64 + 1) as usize;
    let total = w * h * l;
    let mut dist = vec![u32::MAX; total];
    let mut queue: VecDeque<(usize, usize, usize)> = VecDeque::new();

    // Phase 1: all air cells have distance 0.
    for ly in 0..h {
        for lz in 0..l {
            for lx in 0..w {
                let idx = (ly * l + lz) * w + lx;
                if is_air(&states[idx]) {
                    dist[idx] = 0;
                    queue.push_back((lx, ly, lz));
                }
            }
        }
    }
    // Phase 2: non-air cells on the selection boundary have distance 1.
    for ly in 0..h {
        for lz in 0..l {
            for lx in 0..w {
                let on_edge = lx == 0 || lx + 1 == w || ly == 0 || ly + 1 == h || lz == 0 || lz + 1 == l;
                if !on_edge {
                    continue;
                }
                let idx = (ly * l + lz) * w + lx;
                if dist[idx] == u32::MAX {
                    dist[idx] = 1;
                    queue.push_back((lx, ly, lz));
                }
            }
        }
    }

    while let Some((lx, ly, lz)) = queue.pop_front() {
        let d = dist[(ly * l + lz) * w + lx];
        if d >= thickness {
            continue;
        }
        let nd = d + 1;
        let neighbors = [
            (lx.wrapping_sub(1), ly, lz, lx > 0),
            (lx + 1, ly, lz, lx + 1 < w),
            (lx, ly.wrapping_sub(1), lz, ly > 0),
            (lx, ly + 1, lz, ly + 1 < h),
            (lx, ly, lz.wrapping_sub(1), lz > 0),
            (lx, ly, lz + 1, lz + 1 < l),
        ];
        for (nx, ny, nz, ok) in neighbors {
            if !ok {
                continue;
            }
            let nidx = (ny * l + nz) * w + nx;
            if nd < dist[nidx] {
                dist[nidx] = nd;
                queue.push_back((nx, ny, nz));
            }
        }
    }

    let mut targets = Vec::new();
    for ly in 0..h {
        for lz in 0..l {
            for lx in 0..w {
                let idx = (ly * l + lz) * w + lx;
                if !is_air(&states[idx]) && dist[idx] > thickness {
                    targets.push(Pos {
                        x: min.x + lx as i32,
                        y: min.y + ly as i32,
                        z: min.z + lz as i32,
                    });
                }
            }
        }
    }
    geometry::apply_pattern(targets, pattern, min, seed, clipboard)
}

/// Settle non-air blocks downward in each `(x, z)` column of `min..=max`, closing
/// air gaps (`//brush gravity`). When `mask` is provided, only blocks matching the
/// mask fall; non-matching non-air blocks stay fixed and act as solid support.
pub fn build_gravity(
    min: Pos,
    max: Pos,
    states: &[String],
    mask: Option<&GuestMask>,
) -> Vec<(BlockPos, String)> {
    let w = (max.x as i64 - min.x as i64 + 1) as usize;
    let h = (max.y as i64 - min.y as i64 + 1) as usize;
    let l = (max.z as i64 - min.z as i64 + 1) as usize;
    let mut changes = Vec::new();
    let mut col = Vec::with_capacity(h);

    for lz in 0..l {
        for lx in 0..w {
            col.clear();
            col.resize(h, "minecraft:air");
            let mut write_y = 0usize;
            for ly in 0..h {
                let idx = (ly * l + lz) * w + lx;
                let s = states[idx].as_str();
                if is_air(s) {
                    continue;
                }
                if let Some(m) = mask
                    && !matches_guest_mask(s, m)
                {
                    col[ly] = s;
                    write_y = ly + 1;
                } else {
                    col[write_y] = s;
                    write_y += 1;
                }
            }
            for ly in 0..h {
                let idx = (ly * l + lz) * w + lx;
                if states[idx] != col[ly] {
                    changes.push((
                        Pos {
                            x: min.x + lx as i32,
                            y: min.y + ly as i32,
                            z: min.z + lz as i32,
                        }
                        .wit(),
                        col[ly].to_string(),
                    ));
                }
            }
        }
    }
    changes
}

fn subsurface_for<'a>(
    states: &'a [String],
    w: usize,
    l: usize,
    lx: usize,
    lz: usize,
    top_y: i32,
) -> (&'a str, &'a str) {
    let top_state = states[(top_y as usize * l + lz) * w + lx].as_str();
    let sub_state = if top_y > 0 {
        let below = states[((top_y - 1) as usize * l + lz) * w + lx].as_str();
        if is_air(below) { top_state } else { below }
    } else if matches_mask_entry(top_state, "minecraft:grass_block") {
        "minecraft:dirt"
    } else {
        top_state
    };
    (top_state, sub_state)
}

/// Build the `SetBlocks` list for `//smooth [iterations] [mask]` and `//brush smooth`.
/// Computes a 2D heightmap of the highest non-air block per `(x, z)` column,
/// applies `iterations` passes of a 3x3 Gaussian-weighted filter over eligible
/// columns, and raises or lowers columns while preserving surface strata.
pub fn build_smooth(
    min: Pos,
    max: Pos,
    states: &[String],
    iterations: u32,
    mask: Option<&GuestMask>,
) -> Result<Vec<(BlockPos, String)>, String> {
    if iterations == 0 || iterations > MAX_SMOOTH_ITERATIONS {
        return Err(format!("Smooth iterations must be between 1 and {MAX_SMOOTH_ITERATIONS}."));
    }
    let w = (max.x as i64 - min.x as i64 + 1) as usize;
    let h = (max.y as i64 - min.y as i64 + 1) as usize;
    let l = (max.z as i64 - min.z as i64 + 1) as usize;
    let cols = w * l;

    let mut orig_y = vec![-1i32; cols];
    let mut active = vec![true; cols];
    for lz in 0..l {
        for lx in 0..w {
            let col = lz * w + lx;
            for ly in (0..h).rev() {
                let idx = (ly * l + lz) * w + lx;
                if !is_air(&states[idx]) {
                    orig_y[col] = ly as i32;
                    if let Some(m) = mask {
                        if !matches_guest_mask(&states[idx], m) {
                            active[col] = false;
                        }
                    }
                    break;
                }
            }
        }
    }

    let mut heights: Vec<f64> = orig_y.iter().map(|&y| f64::from(y)).collect();
    let mut next = heights.clone();
    const KERNEL: [(isize, isize, f64); 9] = [
        (-1, -1, 1.0), (0, -1, 2.0), (1, -1, 1.0),
        (-1,  0, 2.0), (0,  0, 4.0), (1,  0, 2.0),
        (-1,  1, 1.0), (0,  1, 2.0), (1,  1, 1.0),
    ];

    for _ in 0..iterations {
        for lz in 0..l {
            for lx in 0..w {
                let col = lz * w + lx;
                if !active[col] {
                    continue;
                }
                let mut sum = 0.0;
                let mut weight_sum = 0.0;
                for &(dx, dz, weight) in &KERNEL {
                    let nx = lx as isize + dx;
                    let nz = lz as isize + dz;
                    if nx < 0 || nx >= w as isize || nz < 0 || nz >= l as isize {
                        continue;
                    }
                    let ncol = nz as usize * w + nx as usize;
                    if !active[ncol] {
                        continue;
                    }
                    sum += heights[ncol] * weight;
                    weight_sum += weight;
                }
                if weight_sum > 0.0 {
                    next[col] = sum / weight_sum;
                }
            }
        }
        std::mem::swap(&mut heights, &mut next);
    }

    let max_ly = h as i32 - 1;
    let mut out = Vec::new();
    for lz in 0..l {
        for lx in 0..w {
            let col = lz * w + lx;
            if !active[col] {
                continue;
            }
            let old_y = orig_y[col];
            let target_y = (heights[col].round() as i32).clamp(-1, max_ly);
            if target_y == old_y {
                continue;
            }
            let wx = min.x + lx as i32;
            let wz = min.z + lz as i32;

            if target_y < old_y {
                for ly in (target_y + 1)..=old_y {
                    out.push((Pos { x: wx, y: min.y + ly, z: wz }.wit(), "minecraft:air".into()));
                }
                if target_y >= 0 && old_y >= 0 {
                    let top_state = &states[(old_y as usize * l + lz) * w + lx];
                    let current = &states[(target_y as usize * l + lz) * w + lx];
                    if current != top_state {
                        out.push((Pos { x: wx, y: min.y + target_y, z: wz }.wit(), top_state.clone()));
                    }
                }
            } else {
                // Raising column: pick surface + subsurface from self, or highest active neighbor.
                let material = if old_y >= 0 {
                    Some(subsurface_for(states, w, l, lx, lz, old_y))
                } else {
                    let mut best: Option<(i32, usize, usize)> = None;
                    for &(dx, dz, _) in &KERNEL {
                        let nx = lx as isize + dx;
                        let nz = lz as isize + dz;
                        if nx < 0 || nx >= w as isize || nz < 0 || nz >= l as isize {
                            continue;
                        }
                        let (ux, uz) = (nx as usize, nz as usize);
                        let ncol = uz * w + ux;
                        if active[ncol] && orig_y[ncol] >= 0 {
                            if best.is_none_or(|(by, _, _)| orig_y[ncol] > by) {
                                best = Some((orig_y[ncol], ux, uz));
                            }
                        }
                    }
                    best.map(|(by, ux, uz)| subsurface_for(states, w, l, ux, uz, by))
                };
                let Some((top_state, sub_state)) = material else {
                    continue;
                };
                if old_y >= 0 && top_state != sub_state {
                    out.push((Pos { x: wx, y: min.y + old_y, z: wz }.wit(), sub_state.to_string()));
                }
                for ly in (old_y + 1)..target_y {
                    out.push((Pos { x: wx, y: min.y + ly, z: wz }.wit(), sub_state.to_string()));
                }
                out.push((Pos { x: wx, y: min.y + target_y, z: wz }.wit(), top_state.to_string()));
            }
        }
    }
    Ok(out)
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
        let m = |s: &str| crate::pattern::parse_guest_mask(s).unwrap();
        assert_eq!(count_matching(&states, &m("stone")), 1);
        assert_eq!(count_matching(&states, &m("minecraft:oak_stairs")), 2);
        assert_eq!(count_matching(&states, &m("oak_stairs[facing=north]")), 1);
        assert_eq!(count_matching(&states, &m("stone,air")), 2);
        assert_eq!(count_matching(&states, &m("!air")), 3);
        assert_eq!(count_matching(&states, &m("!stone,air")), 2);
        let positions = vec![
            Pos { x: 0, y: 0, z: 0 },
            Pos { x: 1, y: 0, z: 0 },
            Pos { x: 2, y: 0, z: 0 },
            Pos { x: 3, y: 0, z: 0 },
        ];
        let kept = filter_positions_by_mask(positions, &states, &m("!air"));
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0], Pos { x: 0, y: 0, z: 0 });
        assert_eq!(kept[2], Pos { x: 2, y: 0, z: 0 });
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
        let leave = crate::pattern::parse_pattern("minecraft:air").unwrap();

        // Move east by 1: x=0 becomes air; x=1..=3 become stone, dirt, sand.
        let (changes, (dmin, dmax)) =
            build_move(min, max, &positions, &states, Direction::East, 1, false, &leave, None, 1, 100).unwrap();
        assert_eq!((dmin, dmax), (Pos { x: 1, y: 0, z: 0 }, Pos { x: 3, y: 0, z: 0 }));
        assert_eq!(changes.len(), 4);
        let by_x: BTreeMap<i32, &str> = changes.iter().map(|(p, s)| (p.x, s.as_str())).collect();
        assert_eq!(by_x.len(), 4);
        assert_eq!(by_x[&0], "minecraft:air");
        assert_eq!(by_x[&1], "minecraft:stone");
        assert_eq!(by_x[&2], "minecraft:dirt");
        assert_eq!(by_x[&3], "minecraft:sand");

        // Leave-pattern also supports #clipboard.
        let clip = ClipboardVolume {
            width: 1,
            height: 1,
            length: 1,
            offset: BlockPos { x: 0, y: 0, z: 0 },
            palette: vec!["minecraft:glass".into()],
            cells: vec![0],
            block_entities: Vec::new(),
        };
        let (clip_changes, _) = build_move(
            min,
            max,
            &positions,
            &states,
            Direction::East,
            1,
            false,
            &Pattern::Clipboard,
            Some(&clip),
            1,
            100,
        )
        .unwrap();
        let clip_by_x: BTreeMap<i32, &str> = clip_changes.iter().map(|(p, s)| (p.x, s.as_str())).collect();
        assert_eq!(clip_by_x[&0], "minecraft:glass");
    }

    #[test]
    fn overlay_places_above_highest_non_air_in_each_column() {
        // 2x3x1 box: x=0 has stone at y=0, air at y=1..=2; x=1 has stone at y=0..=2 (full).
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 1, y: 2, z: 0 };
        // Order: (y=0,x=0), (y=0,x=1), (y=1,x=0), (y=1,x=1), (y=2,x=0), (y=2,x=1)
        let states = vec![
            "minecraft:stone".into(),
            "minecraft:stone".into(),
            "minecraft:air".into(),
            "minecraft:stone".into(),
            "minecraft:air".into(),
            "minecraft:stone".into(),
        ];
        let pat = crate::pattern::parse_pattern("minecraft:snow").unwrap();
        let changes = build_overlay(min, max, &states, &pat, None, 7).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].0.x, changes[0].0.y, changes[0].0.z), (0, 1, 0));
        assert_eq!(changes[0].1, "minecraft:snow");
    }

    #[test]
    fn naturalize_layers_grass_dirt_stone_and_preserves_ores() {
        // 1x6x1 column of stone with coal_ore at y=3.
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 0, y: 5, z: 0 };
        let states = vec![
            "minecraft:dirt".into(),     // y=0 (depth 5 -> stone)
            "minecraft:stone".into(),    // y=1 (depth 4 -> stone, unchanged)
            "minecraft:stone".into(),    // y=2 (depth 3 -> dirt)
            "minecraft:coal_ore".into(), // y=3 (depth 2 -> untouched)
            "minecraft:stone".into(),    // y=4 (depth 1 -> dirt)
            "minecraft:stone".into(),    // y=5 (depth 0 -> grass_block)
        ];
        let changes = build_naturalize(min, max, &states);
        let by_y: BTreeMap<i32, &str> = changes.iter().map(|(p, s)| (p.y, s.as_str())).collect();
        assert_eq!(by_y.get(&5), Some(&"minecraft:grass_block"));
        assert_eq!(by_y.get(&4), Some(&"minecraft:dirt"));
        assert_eq!(by_y.get(&3), None);
        assert_eq!(by_y.get(&2), Some(&"minecraft:dirt"));
        assert_eq!(by_y.get(&1), None);
        assert_eq!(by_y.get(&0), Some(&"minecraft:stone"));
    }

    #[test]
    fn hollow_preserves_shell_and_hollows_interior() {
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 2, y: 2, z: 2 }; // 3x3x3 solid stone
        let states = vec!["minecraft:stone".to_string(); 27];
        let air = crate::pattern::parse_pattern("minecraft:air").unwrap();

        let changes = build_hollow(min, max, &states, 1, &air, None, 1).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].0.x, changes[0].0.y, changes[0].0.z), (1, 1, 1));
        assert_eq!(changes[0].1, "minecraft:air");

        // Thickness 2 on a 3x3x3 cube leaves no interior to hollow.
        assert!(build_hollow(min, max, &states, 2, &air, None, 1).unwrap().is_empty());

        // Invalid thickness rejected.
        assert!(build_hollow(min, max, &states, 0, &air, None, 1).is_err());
        assert!(build_hollow(min, max, &states, MAX_HOLLOW_THICKNESS + 1, &air, None, 1).is_err());
    }

    #[test]
    fn gravity_settles_blocks_and_respects_immovable_mask() {
        // 1x5x1 column: y=0 air, y=1 stone, y=2 air, y=3 sand, y=4 gravel.
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 0, y: 4, z: 0 };
        let states = vec![
            "minecraft:air".into(),
            "minecraft:stone".into(),
            "minecraft:air".into(),
            "minecraft:sand".into(),
            "minecraft:gravel".into(),
        ];

        // Unmasked: stone->0, sand->1, gravel->2, air->3..=4.
        let changes = build_gravity(min, max, &states, None);
        let by_y: BTreeMap<i32, &str> = changes.iter().map(|(p, s)| (p.y, s.as_str())).collect();
        assert_eq!(by_y.get(&0), Some(&"minecraft:stone"));
        assert_eq!(by_y.get(&1), Some(&"minecraft:sand"));
        assert_eq!(by_y.get(&2), Some(&"minecraft:gravel"));
        assert_eq!(by_y.get(&3), Some(&"minecraft:air"));
        assert_eq!(by_y.get(&4), Some(&"minecraft:air"));

        // Masked to sand,gravel: stone stays fixed at y=1; sand settles at y=2, gravel at y=3, y=4 air.
        let mask = crate::pattern::parse_guest_mask("sand,gravel").unwrap();
        let masked = build_gravity(min, max, &states, Some(&mask));
        let m_by_y: BTreeMap<i32, &str> = masked.iter().map(|(p, s)| (p.y, s.as_str())).collect();
        assert_eq!(m_by_y.get(&0), None);
        assert_eq!(m_by_y.get(&1), None);
        assert_eq!(m_by_y.get(&2), Some(&"minecraft:sand"));
        assert_eq!(m_by_y.get(&3), Some(&"minecraft:gravel"));
        assert_eq!(m_by_y.get(&4), Some(&"minecraft:air"));
    }

    #[test]
    fn smooth_flattens_spike_and_respects_mask() {
        // 3x5x3 box: flat grass_block at y=0, with a 3-block stone/grass spike at (1, 1..=3, 1).
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 2, y: 4, z: 2 };
        let mut states = vec!["minecraft:air".to_string(); 3 * 5 * 3];
        let set = |states: &mut [String], x: usize, y: usize, z: usize, s: &str| {
            states[(y * 3 + z) * 3 + x] = s.to_string();
        };
        for z in 0..3 {
            for x in 0..3 {
                set(&mut states, x, 0, z, "minecraft:grass_block");
            }
        }
        set(&mut states, 1, 0, 1, "minecraft:stone");
        set(&mut states, 1, 1, 1, "minecraft:dirt");
        set(&mut states, 1, 2, 1, "minecraft:dirt");
        set(&mut states, 1, 3, 1, "minecraft:grass_block");

        let changes = build_smooth(min, max, &states, 1, None).unwrap();
        assert!(!changes.is_empty());
        // Center spike top (1,3,1) and (1,2,1) must be cleared to air, and (1,1,1) gets grass_block.
        let by_pos: BTreeMap<(i32, i32, i32), &str> =
            changes.iter().map(|(p, s)| ((p.x, p.y, p.z), s.as_str())).collect();
        assert_eq!(by_pos.get(&(1, 3, 1)), Some(&"minecraft:air"));
        assert_eq!(by_pos.get(&(1, 2, 1)), Some(&"minecraft:air"));
        assert_eq!(by_pos.get(&(1, 1, 1)), Some(&"minecraft:grass_block"));

        // With a mask excluding grass_block (only stone), nothing changes because all tops are grass_block.
        let stone_mask = crate::pattern::parse_guest_mask("stone").unwrap();
        assert!(build_smooth(min, max, &states, 1, Some(&stone_mask)).unwrap().is_empty());

        // Invalid iteration counts rejected.
        assert!(build_smooth(min, max, &states, 0, None).is_err());
        assert!(build_smooth(min, max, &states, MAX_SMOOTH_ITERATIONS + 1, None).is_err());
    }
}
