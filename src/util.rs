//! Classic WorldEdit utility commands (`//drain`, `//fixwater`, `//fixlava`,
//! `//thaw`, `//snow`) built over bounded `world.get-blocks` reads and paced
//! `RegionOp::SetBlocks` writes.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::pattern::GuestMask;
use crate::region;
use crate::selection::{volume, Pos};

/// Maximum radius accepted for player-centered utility commands.
pub const MAX_UTIL_RADIUS: i32 = 64;

/// Parse and validate a utility command radius (`1..=MAX_UTIL_RADIUS`).
pub fn parse_radius(text: &str) -> Result<i32, String> {
    let r: i32 = text.parse().map_err(|_| format!("Invalid radius '{text}'."))?;
    if r <= 0 {
        return Err("Radius must be at least 1.".into());
    }
    if r > MAX_UTIL_RADIUS {
        return Err(format!("Radius {r} exceeds the maximum ({MAX_UTIL_RADIUS})."));
    }
    Ok(r)
}

/// Enumerate all positions in a vertical cylinder of horizontal radius `radius`
/// and explicit vertical span `y_lo..=y_hi` (clamped to `min_y..max_y_excl`).
///
/// Positions are grouped by `(x, z)` column (matching `columns`) with `y`
/// increasing from `y_lo` to `y_hi`, so column `i` occupies
/// `states[i * height .. (i + 1) * height]`.
pub fn column_grid_range(
    center: Pos,
    radius: i32,
    y_lo: i32,
    y_hi: i32,
    min_y: i32,
    max_y_excl: i32,
    cap: u64,
) -> Result<(Vec<Pos>, Vec<(i32, i32)>, i32, i32), String> {
    if radius <= 0 || radius > MAX_UTIL_RADIUS {
        return Err(format!("Radius must be between 1 and {MAX_UTIL_RADIUS}."));
    }
    let y_lo = y_lo.max(min_y);
    let y_hi = y_hi.min(max_y_excl.saturating_sub(1));
    if y_lo > y_hi {
        return Err("Scan range is outside world build height.".into());
    }

    let r2 = i64::from(radius) * i64::from(radius);
    let mut columns = Vec::new();
    for dz in -radius..=radius {
        let Some(z) = center.z.checked_add(dz) else {
            return Err("Coordinate overflow.".into());
        };
        for dx in -radius..=radius {
            if i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz) > r2 {
                continue;
            }
            let Some(x) = center.x.checked_add(dx) else {
                return Err("Coordinate overflow.".into());
            };
            columns.push((x, z));
        }
    }

    let height = (i64::from(y_hi) - i64::from(y_lo) + 1) as u64;
    let total = (columns.len() as u64).checked_mul(height).unwrap_or(u64::MAX);
    if total > cap {
        return Err(format!("Too many blocks to scan: {total} (max {cap}). Use a smaller radius."));
    }

    let mut positions = Vec::with_capacity(total as usize);
    for &(x, z) in &columns {
        for y in y_lo..=y_hi {
            positions.push(Pos { x, y, z });
        }
    }
    Ok((positions, columns, y_lo, y_hi))
}

/// Enumerate all positions in a vertical cylinder of horizontal radius `radius`
/// and vertical span `center.y - radius ..= center.y + radius` clamped to
/// `min_y..max_y_excl`.
pub fn column_grid(
    center: Pos,
    radius: i32,
    min_y: i32,
    max_y_excl: i32,
    cap: u64,
) -> Result<(Vec<Pos>, Vec<(i32, i32)>, i32, i32), String> {
    column_grid_range(
        center,
        radius,
        center.y.saturating_sub(radius),
        center.y.saturating_add(radius),
        min_y,
        max_y_excl,
        cap,
    )
}

/// Flood-fill air positions reachable from `center` within a scanned column grid
/// (`y_lo..=y_hi`, where `y_hi <= center.y`).
///
/// When `recursive` is false (`//fill`), BFS expands horizontally and downward
/// only (`±x, ±z, -y`). When `recursive` is true (`//fillr`), BFS expands in all
/// 6 directions (`±x, ±z, ±y`) within `y_lo..=y_hi` so overhangs/caves below
/// `center.y` are also filled.
pub fn fill_cavity(
    center: Pos,
    columns: &[(i32, i32)],
    y_lo: i32,
    y_hi: i32,
    states: &[String],
    recursive: bool,
) -> Vec<Pos> {
    if center.y < y_lo || center.y > y_hi {
        return Vec::new();
    }
    let height = (i64::from(y_hi) - i64::from(y_lo) + 1) as usize;
    let col_idx: HashMap<(i32, i32), usize> = columns.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let Some(&start_col) = col_idx.get(&(center.x, center.z)) else {
        return Vec::new();
    };
    let start_ly = (center.y - y_lo) as usize;
    if !region::is_air(&states[start_col * height + start_ly]) {
        return Vec::new();
    }

    let mut visited = vec![false; columns.len() * height];
    let mut queue = VecDeque::new();
    visited[start_col * height + start_ly] = true;
    queue.push_back((start_col, start_ly));

    let mut filled = Vec::new();
    while let Some((ci, ly)) = queue.pop_front() {
        let (x, z) = columns[ci];
        let y = y_lo + ly as i32;
        filled.push(Pos { x, y, z });

        // Horizontal neighbors.
        for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
            if let Some(&nci) = col_idx.get(&(nx, nz)) {
                let idx = nci * height + ly;
                if !visited[idx] && region::is_air(&states[idx]) {
                    visited[idx] = true;
                    queue.push_back((nci, ly));
                }
            }
        }
        // Downward neighbor.
        if ly > 0 {
            let idx = ci * height + (ly - 1);
            if !visited[idx] && region::is_air(&states[idx]) {
                visited[idx] = true;
                queue.push_back((ci, ly - 1));
            }
        }
        // Upward neighbor (only for //fillr, still bounded by y_hi <= center.y).
        if recursive && ly + 1 < height {
            let idx = ci * height + (ly + 1);
            if !visited[idx] && region::is_air(&states[idx]) {
                visited[idx] = true;
                queue.push_back((ci, ly + 1));
            }
        }
    }
    filled
}

fn split_name_props(state: &str) -> (&str, Option<&str>) {
    match state.find('[') {
        Some(open) if state.ends_with(']') => (&state[..open], Some(&state[open + 1..state.len() - 1])),
        _ => (state, None),
    }
}

fn is_block(state: &str, canonical: &str) -> bool {
    let (name, _) = split_name_props(state);
    if name.contains(':') {
        name == canonical
    } else {
        canonical.strip_prefix("minecraft:").is_some_and(|bare| name == bare)
    }
}

fn prop_value<'a>(state: &'a str, key: &str) -> Option<&'a str> {
    let (_, props) = split_name_props(state);
    props?
        .split(',')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// If `state` contains `waterlogged=true`, return the same state with `waterlogged=false`.
fn unwaterlog(state: &str) -> Option<String> {
    let (name, props) = split_name_props(state);
    let props = props?;
    let mut changed = false;
    let mut out = Vec::new();
    for pair in props.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "waterlogged" && v == "true" {
                out.push("waterlogged=false".to_string());
                changed = true;
            } else {
                out.push(pair.to_string());
            }
        }
    }
    if changed {
        Some(format!("{name}[{}]", out.join(",")))
    } else {
        None
    }
}

/// `//drain <radius> [-w]`: remove water and lava (and optionally clear
/// `waterlogged=true` properties).
pub fn build_drain(
    positions: &[Pos],
    states: &[String],
    include_waterlogged: bool,
) -> Vec<(BlockPos, String)> {
    let mut out = Vec::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if is_block(state, "minecraft:water") || is_block(state, "minecraft:lava") {
            out.push((pos.wit(), "minecraft:air".into()));
        } else if include_waterlogged {
            if let Some(dry) = unwaterlog(state) {
                out.push((pos.wit(), dry));
            }
        }
    }
    out
}

/// `//fixwater` / `//fixlava`: convert flowing fluid blocks (`level != 0`) into
/// full source blocks (`level=0`, represented as the default state `fluid`).
pub fn build_fix_fluid(
    positions: &[Pos],
    states: &[String],
    fluid: &str,
) -> Vec<(BlockPos, String)> {
    let mut out = Vec::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if is_block(state, fluid) {
            if let Some(level) = prop_value(state, "level") {
                if level != "0" {
                    out.push((pos.wit(), fluid.to_string()));
                }
            }
        }
    }
    out
}

/// `//thaw <radius>`: clear snow layers (`minecraft:snow`) and melt `minecraft:ice`
/// into still water.
pub fn build_thaw(positions: &[Pos], states: &[String]) -> Vec<(BlockPos, String)> {
    let mut out = Vec::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if is_block(state, "minecraft:snow") {
            out.push((pos.wit(), "minecraft:air".into()));
        } else if is_block(state, "minecraft:ice") {
            out.push((pos.wit(), "minecraft:water".into()));
        }
    }
    out
}

/// `//snow <radius>`: for each column, freeze top still water to `minecraft:ice`
/// and cover exposed solid surfaces with `minecraft:snow`.
pub fn build_snow(
    columns: &[(i32, i32)],
    y_lo: i32,
    y_hi: i32,
    states: &[String],
) -> Vec<(BlockPos, String)> {
    let h = (i64::from(y_hi) - i64::from(y_lo) + 1) as usize;
    let mut out = Vec::new();
    for (col_idx, &(x, z)) in columns.iter().enumerate() {
        let slice = &states[col_idx * h..(col_idx + 1) * h];
        for ly in (0..h).rev() {
            let state = &slice[ly];
            if region::is_air(state) {
                continue;
            }
            if is_block(state, "minecraft:water") {
                // Only freeze still water (default omitted level, or explicit level=0).
                if prop_value(state, "level").is_none_or(|lvl| lvl == "0") {
                    out.push((Pos { x, y: y_lo + ly as i32, z }.wit(), "minecraft:ice".into()));
                }
                break;
            }
            if is_block(state, "minecraft:lava")
                || is_block(state, "minecraft:snow")
                || is_block(state, "minecraft:ice")
                || is_block(state, "minecraft:packed_ice")
                || is_block(state, "minecraft:blue_ice")
                || is_block(state, "minecraft:fire")
                || is_block(state, "minecraft:soul_fire")
            {
                break;
            }
            if ly + 1 < h {
                out.push((Pos { x, y: y_lo + (ly + 1) as i32, z }.wit(), "minecraft:snow".into()));
            }
            break;
        }
    }
    out
}

/// `//green <radius> [-f]`: convert exposed `minecraft:dirt` (and with `-f`,
/// `minecraft:coarse_dirt`) with air directly above into `minecraft:grass_block`.
pub fn build_green(
    columns: &[(i32, i32)],
    y_lo: i32,
    y_hi: i32,
    states: &[String],
    include_coarse: bool,
) -> Vec<(BlockPos, String)> {
    let h = (i64::from(y_hi) - i64::from(y_lo) + 1) as usize;
    let mut out = Vec::new();
    for (col_idx, &(x, z)) in columns.iter().enumerate() {
        let slice = &states[col_idx * h..(col_idx + 1) * h];
        for ly in 0..h.saturating_sub(1) {
            let state = &slice[ly];
            let convertible = is_block(state, "minecraft:dirt")
                || (include_coarse && is_block(state, "minecraft:coarse_dirt"));
            if convertible && region::is_air(&slice[ly + 1]) {
                out.push((Pos { x, y: y_lo + ly as i32, z }.wit(), "minecraft:grass_block".into()));
            }
        }
    }
    out
}

/// `//extinguish <radius>` / `//ex <radius>`: clear `minecraft:fire` and `minecraft:soul_fire`.
pub fn build_extinguish(positions: &[Pos], states: &[String]) -> Vec<(BlockPos, String)> {
    let mut out = Vec::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if is_block(state, "minecraft:fire") || is_block(state, "minecraft:soul_fire") {
            out.push((pos.wit(), "minecraft:air".into()));
        }
    }
    out
}

/// `//removenear <mask> [radius]`: clear non-air blocks matching `mask`.
pub fn build_removenear(
    positions: &[Pos],
    states: &[String],
    mask: &GuestMask,
) -> Vec<(BlockPos, String)> {
    let mut out = Vec::new();
    for (pos, state) in positions.iter().zip(states.iter()) {
        if !region::is_air(state) && region::matches_guest_mask(state, mask) {
            out.push((pos.wit(), "minecraft:air".into()));
        }
    }
    out
}

/// Deterministic coordinate hash in `[0, 1000)` for `//flora` scattering.
fn flora_roll(x: i32, y: i32, z: i32, seed: u64) -> u64 {
    let mut v = seed
        ^ (i64::from(x) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (i64::from(y) as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
        ^ (i64::from(z) as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (v ^ (v >> 31)) % 1000
}

/// `//flora <radius>`: scatter grass/flowers on exposed `minecraft:grass_block`
/// and cacti/dead bushes on exposed `minecraft:sand` / `minecraft:red_sand`.
pub fn build_flora(
    columns: &[(i32, i32)],
    y_lo: i32,
    y_hi: i32,
    states: &[String],
    seed: u64,
) -> Vec<(BlockPos, String)> {
    let h = (i64::from(y_hi) - i64::from(y_lo) + 1) as usize;
    if h < 2 {
        return Vec::new();
    }
    let col_map: HashMap<(i32, i32), usize> =
        columns.iter().enumerate().map(|(idx, &xz)| (xz, idx)).collect();
    let mut placed_cacti: HashSet<(i32, i32, i32)> = HashSet::new();
    let mut out = Vec::new();

    for (col_idx, &(x, z)) in columns.iter().enumerate() {
        let slice = &states[col_idx * h..(col_idx + 1) * h];
        // Find highest non-air block in the column.
        let Some(top_ly) = (0..h).rev().find(|&ly| !region::is_air(&slice[ly])) else {
            continue;
        };
        if top_ly + 1 >= h {
            continue;
        }
        let surface = &slice[top_ly];
        let place_y = y_lo + (top_ly + 1) as i32;
        let roll = flora_roll(x, place_y, z, seed);

        if is_block(surface, "minecraft:grass_block") {
            if roll < 350 {
                let plant = if roll < 252 {
                    "minecraft:short_grass"
                } else if roll < 301 {
                    "minecraft:dandelion"
                } else {
                    "minecraft:poppy"
                };
                out.push((Pos { x, y: place_y, z }.wit(), plant.into()));
            }
        } else if is_block(surface, "minecraft:sand") || is_block(surface, "minecraft:red_sand") {
            if roll < 150 {
                let want_cactus = roll >= 98;
                let can_cactus = want_cactus
                    && [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)].into_iter().all(|(nx, nz)| {
                        if placed_cacti.contains(&(nx, place_y, nz)) {
                            return false;
                        }
                        match col_map.get(&(nx, nz)) {
                            Some(&n_idx) => region::is_air(&states[n_idx * h + top_ly + 1]),
                            None => true,
                        }
                    });
                let plant = if can_cactus {
                    placed_cacti.insert((x, place_y, z));
                    "minecraft:cactus"
                } else {
                    "minecraft:dead_bush"
                };
                out.push((Pos { x, y: place_y, z }.wit(), plant.into()));
            }
        }
    }
    out
}

/// Compute the fill box `(min, max)` for `//removeabove [size] [height]` and
/// `//removebelow [size] [height]`. `size` is the horizontal radius + 1
/// (`1` = 1x1 column, `2` = 3x3).
pub fn vertical_remove_box(
    center: Pos,
    size: i32,
    height: Option<i32>,
    above: bool,
    min_y: i32,
    max_y_excl: i32,
    cap: u64,
) -> Result<(Pos, Pos), String> {
    if size <= 0 || size > MAX_UTIL_RADIUS {
        return Err(format!("Size must be between 1 and {MAX_UTIL_RADIUS}."));
    }
    if let Some(h) = height {
        if h <= 0 {
            return Err("Height must be at least 1.".into());
        }
    }
    let half = size - 1;
    let x_lo = center.x.checked_sub(half).ok_or("Coordinate overflow.")?;
    let x_hi = center.x.checked_add(half).ok_or("Coordinate overflow.")?;
    let z_lo = center.z.checked_sub(half).ok_or("Coordinate overflow.")?;
    let z_hi = center.z.checked_add(half).ok_or("Coordinate overflow.")?;

    let top_y = max_y_excl.saturating_sub(1);
    let (y_lo, y_hi) = if above {
        let start = center.y.max(min_y);
        let end = match height {
            Some(h) => center.y.saturating_add(h.saturating_sub(1)).min(top_y),
            None => top_y,
        };
        (start, end)
    } else {
        let end = center.y.saturating_sub(1).min(top_y);
        let start = match height {
            Some(h) => center.y.saturating_sub(h).max(min_y),
            None => min_y,
        };
        (start, end)
    };
    if y_lo > y_hi {
        return Err("Target range is outside world build height.".into());
    }
    let min = Pos { x: x_lo, y: y_lo, z: z_lo };
    let max = Pos { x: x_hi, y: y_hi, z: z_hi };
    let total = volume(min, max);
    if total > cap {
        return Err(format!("Too many blocks to remove: {total} (max {cap})."));
    }
    Ok((min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_radius_enforces_bounds() {
        assert_eq!(parse_radius("1").unwrap(), 1);
        assert_eq!(parse_radius("16").unwrap(), 16);
        assert!(parse_radius("0").is_err());
        assert!(parse_radius("-4").is_err());
        assert!(parse_radius("999").is_err());
        assert!(parse_radius("abc").is_err());
    }

    #[test]
    fn column_grid_clamps_height_and_caps_volume() {
        let (positions, cols, y_lo, y_hi) =
            column_grid(Pos { x: 0, y: 0, z: 0 }, 1, -1, 10, 1000).unwrap();
        // Radius 1 circle has 5 columns: (0,0), (±1,0), (0,±1).
        assert_eq!(cols.len(), 5);
        assert_eq!((y_lo, y_hi), (-1, 1));
        assert_eq!(positions.len(), 15);
        // Cap rejection.
        assert!(column_grid(Pos { x: 0, y: 0, z: 0 }, 1, -1, 10, 14).is_err());
    }

    #[test]
    fn drain_handles_fluids_and_waterlogged_flag() {
        let positions = vec![
            Pos { x: 0, y: 0, z: 0 },
            Pos { x: 1, y: 0, z: 0 },
            Pos { x: 2, y: 0, z: 0 },
            Pos { x: 3, y: 0, z: 0 },
        ];
        let states = vec![
            "minecraft:water".into(),
            "minecraft:lava[level=4]".into(),
            "minecraft:oak_stairs[facing=north,waterlogged=true]".into(),
            "minecraft:stone".into(),
        ];

        let dry = build_drain(&positions, &states, false);
        assert_eq!(dry.len(), 2);
        assert!(dry.iter().all(|(_, s)| s == "minecraft:air"));

        let dry_wl = build_drain(&positions, &states, true);
        assert_eq!(dry_wl.len(), 3);
        assert_eq!(dry_wl[2].1, "minecraft:oak_stairs[facing=north,waterlogged=false]");
    }

    #[test]
    fn fix_fluid_only_updates_flowing_blocks() {
        let positions = vec![
            Pos { x: 0, y: 0, z: 0 },
            Pos { x: 1, y: 0, z: 0 },
            Pos { x: 2, y: 0, z: 0 },
            Pos { x: 3, y: 0, z: 0 },
        ];
        let states = vec![
            "minecraft:water".into(),
            "minecraft:water[level=0]".into(),
            "minecraft:water[level=5]".into(),
            "minecraft:lava[level=3]".into(),
        ];
        let fixed_water = build_fix_fluid(&positions, &states, "minecraft:water");
        assert_eq!(fixed_water.len(), 1);
        assert_eq!(fixed_water[0].0.x, 2);
        assert_eq!(fixed_water[0].1, "minecraft:water");

        let fixed_lava = build_fix_fluid(&positions, &states, "minecraft:lava");
        assert_eq!(fixed_lava.len(), 1);
        assert_eq!(fixed_lava[0].0.x, 3);
        assert_eq!(fixed_lava[0].1, "minecraft:lava");
    }

    #[test]
    fn thaw_and_snow_transform_expected_blocks() {
        let positions = vec![
            Pos { x: 0, y: 0, z: 0 },
            Pos { x: 1, y: 0, z: 0 },
            Pos { x: 2, y: 0, z: 0 },
        ];
        let states = vec![
            "minecraft:snow[layers=3]".into(),
            "minecraft:ice".into(),
            "minecraft:stone".into(),
        ];
        let thawed = build_thaw(&positions, &states);
        assert_eq!(thawed.len(), 2);
        assert_eq!(thawed[0].1, "minecraft:air");
        assert_eq!(thawed[1].1, "minecraft:water");

        // 3 columns, y=0..=1:
        // col 0: stone at y=0, air at y=1 -> snow at y=1
        // col 1: still water at y=0, air at y=1 -> ice at y=0
        // col 2: snow at y=0, air at y=1 -> unchanged
        let cols = vec![(0, 0), (1, 0), (2, 0)];
        let col_states = vec![
            "minecraft:stone".into(),
            "minecraft:air".into(),
            "minecraft:water".into(),
            "minecraft:air".into(),
            "minecraft:snow".into(),
            "minecraft:air".into(),
        ];
        let snowed = build_snow(&cols, 0, 1, &col_states);
        assert_eq!(snowed.len(), 2);
        assert_eq!((snowed[0].0.x, snowed[0].0.y, snowed[0].1.as_str()), (0, 1, "minecraft:snow"));
        assert_eq!((snowed[1].0.x, snowed[1].0.y, snowed[1].1.as_str()), (1, 0, "minecraft:ice"));
    }

    #[test]
    fn green_extinguish_and_removenear_transform_expected_blocks() {
        // Green: 2 columns, y=0..=2.
        // col 0: dirt at y=0, air at y=1, dirt at y=2 (top boundary -> skipped)
        // col 1: coarse_dirt at y=0, air at y=1, air at y=2
        let cols = vec![(0, 0), (1, 0)];
        let col_states = vec![
            "minecraft:dirt".into(),
            "minecraft:air".into(),
            "minecraft:dirt".into(),
            "minecraft:coarse_dirt".into(),
            "minecraft:air".into(),
            "minecraft:air".into(),
        ];
        let g = build_green(&cols, 0, 2, &col_states, false);
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].0.x, g[0].0.y, g[0].1.as_str()), (0, 0, "minecraft:grass_block"));

        let g_force = build_green(&cols, 0, 2, &col_states, true);
        assert_eq!(g_force.len(), 2);

        // Extinguish: fire and soul_fire cleared, stone untouched.
        let positions = vec![
            Pos { x: 0, y: 0, z: 0 },
            Pos { x: 1, y: 0, z: 0 },
            Pos { x: 2, y: 0, z: 0 },
        ];
        let states = vec![
            "minecraft:fire[age=3]".into(),
            "minecraft:soul_fire".into(),
            "minecraft:stone".into(),
        ];
        let ex = build_extinguish(&positions, &states);
        assert_eq!(ex.len(), 2);
        assert!(ex.iter().all(|(_, s)| s == "minecraft:air"));

        // Removenear with negated mask: !stone removes fire and soul_fire but not air.
        let mask = crate::pattern::parse_guest_mask("!stone").unwrap();
        let rem = build_removenear(&positions, &states, &mask);
        assert_eq!(rem.len(), 2);
    }

    #[test]
    fn vertical_remove_box_handles_above_below_and_caps() {
        let c = Pos { x: 10, y: 64, z: -5 };
        let (min, max) = vertical_remove_box(c, 2, Some(5), true, -64, 320, 1000).unwrap();
        assert_eq!(min, Pos { x: 9, y: 64, z: -6 });
        assert_eq!(max, Pos { x: 11, y: 68, z: -4 });

        let (min_b, max_b) = vertical_remove_box(c, 1, Some(10), false, -64, 320, 1000).unwrap();
        assert_eq!(min_b, Pos { x: 10, y: 54, z: -5 });
        assert_eq!(max_b, Pos { x: 10, y: 63, z: -5 });

        // Reject invalid size, height, or volume cap.
        assert!(vertical_remove_box(c, 0, None, true, -64, 320, 1000).is_err());
        assert!(vertical_remove_box(c, 2, Some(0), true, -64, 320, 1000).is_err());
        assert!(vertical_remove_box(c, 2, Some(5), true, -64, 320, 44).is_err());
    }

    #[test]
    fn flora_scatters_on_grass_and_sand_without_adjacent_cacti() {
        let mut cols = Vec::new();
        let mut states = Vec::new();
        // 10x10 grass_block platform at y=0, air at y=1.
        for z in 0..10 {
            for x in 0..10 {
                cols.push((x, z));
                states.push("minecraft:grass_block".into());
                states.push("minecraft:air".into());
            }
        }
        let grass_flora = build_flora(&cols, 0, 1, &states, 42);
        assert!(!grass_flora.is_empty() && grass_flora.len() < 100);
        assert!(grass_flora.iter().all(|(p, s)| {
            p.y == 1
                && matches!(
                    s.as_str(),
                    "minecraft:short_grass" | "minecraft:dandelion" | "minecraft:poppy"
                )
        }));

        // 10x10 sand platform at y=0, air at y=1.
        let sand_states: Vec<String> = (0..100)
            .flat_map(|_| ["minecraft:sand".to_string(), "minecraft:air".to_string()])
            .collect();
        let desert_flora = build_flora(&cols, 0, 1, &sand_states, 99);
        assert!(!desert_flora.is_empty());
        let cacti: HashSet<(i32, i32)> = desert_flora
            .iter()
            .filter(|(_, s)| s == "minecraft:cactus")
            .map(|(p, _)| (p.x, p.z))
            .collect();
        for &(x, z) in &cacti {
            assert!(!cacti.contains(&(x + 1, z)), "adjacent cacti must not be placed");
            assert!(!cacti.contains(&(x, z + 1)), "adjacent cacti must not be placed");
        }
    }

    #[test]
    fn fill_cavity_distinguishes_downward_and_recursive_overhangs() {
        // 3 columns along X: x=0, x=1, x=2 at z=0, y in 0..=2.
        // Center is at (0, 2, 0).
        // Wall at (1, 2, 0) = stone, (1, 1, 0) = stone, (1, 0, 0) = air (tunnel under wall).
        // Pocket behind wall at (2, 0, 0) = air, (2, 1, 0) = air, (2, 2, 0) = air.
        let cols = vec![(0, 0), (1, 0), (2, 0)];
        let states = vec![
            // col (0, 0): y=0..=2 all air
            "minecraft:air".into(),
            "minecraft:air".into(),
            "minecraft:air".into(),
            // col (1, 0): y=0 air, y=1 stone, y=2 stone
            "minecraft:air".into(),
            "minecraft:stone".into(),
            "minecraft:stone".into(),
            // col (2, 0): y=0..=2 all air
            "minecraft:air".into(),
            "minecraft:air".into(),
            "minecraft:air".into(),
        ];
        let center = Pos { x: 0, y: 2, z: 0 };

        // Non-recursive //fill reaches (0, 0..=2), (1, 0), and (2, 0), but cannot climb up to (2, 1..=2).
        let flat = fill_cavity(center, &cols, 0, 2, &states, false);
        assert_eq!(flat.len(), 5);
        assert!(flat.contains(&Pos { x: 2, y: 0, z: 0 }));
        assert!(!flat.contains(&Pos { x: 2, y: 1, z: 0 }));

        // Recursive //fillr climbs into the overhang pocket (2, 1) and (2, 2).
        let rec = fill_cavity(center, &cols, 0, 2, &states, true);
        assert_eq!(rec.len(), 7);
        assert!(rec.contains(&Pos { x: 2, y: 1, z: 0 }));
        assert!(rec.contains(&Pos { x: 2, y: 2, z: 0 }));

        // Starting inside a solid block fills nothing.
        assert!(fill_cavity(Pos { x: 1, y: 2, z: 0 }, &cols, 0, 2, &states, true).is_empty());
    }
}
