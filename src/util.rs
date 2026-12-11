//! Classic WorldEdit utility commands (`//drain`, `//fixwater`, `//fixlava`,
//! `//thaw`, `//snow`) built over bounded `world.get-blocks` reads and paced
//! `RegionOp::SetBlocks` writes.

use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::region;
use crate::selection::Pos;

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
/// and vertical span `center.y - radius ..= center.y + radius` clamped to
/// `min_y..max_y_excl`.
///
/// Positions are grouped by `(x, z)` column (matching `columns`) with `y`
/// increasing from `y_lo` to `y_hi`, so column `i` occupies
/// `states[i * height .. (i + 1) * height]`.
pub fn column_grid(
    center: Pos,
    radius: i32,
    min_y: i32,
    max_y_excl: i32,
    cap: u64,
) -> Result<(Vec<Pos>, Vec<(i32, i32)>, i32, i32), String> {
    if radius <= 0 || radius > MAX_UTIL_RADIUS {
        return Err(format!("Radius must be between 1 and {MAX_UTIL_RADIUS}."));
    }
    let y_lo = center.y.saturating_sub(radius).max(min_y);
    let y_hi = center.y.saturating_add(radius).min(max_y_excl.saturating_sub(1));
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
}
