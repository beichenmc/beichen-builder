//! Procedural region geometry (`//walls`, `//faces`, `//sphere`, `//hsphere`,
//! `//cyl`, `//hcyl`, `//cone`, `//hcone`, `//pyramid`, `//hpyramid`) producing bounded
//! `(BlockPos, BlockState)` lists for `RegionOp::SetBlocks`.

use std::collections::HashSet;

use crate::bindings::beichenmc::plugin::region_jobs::{ClipboardVolume, WeightedState};
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::pattern::Pattern;
use crate::selection::Pos;

/// Hard cap on blocks emitted into a single `RegionOp::SetBlocks` vector so
/// guest WASM memory stays bounded even when `config.max_blocks` is large.
pub const MAX_SET_BLOCKS: u64 = 500_000;

/// Maximum radius accepted for spheres and cylinders (rejects huge loops in O(1)).
pub const MAX_RADIUS: f64 = 128.0;

/// Maximum height accepted for cylinders.
pub const MAX_CYL_HEIGHT: i32 = 512;

/// Maximum height/size accepted for pyramids.
pub const MAX_PYRAMID_SIZE: i32 = 128;

/// Maximum thickness (radius around centerline) accepted for `//line`.
pub const MAX_LINE_THICKNESS: i32 = 16;

/// Tiny SplitMix64 PRNG for deterministic weighted pattern sampling.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0.0, 1.0)`.
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }
}

/// Draw block states from a parsed weighted pattern deterministically.
pub fn assign_pattern(
    positions: Vec<Pos>,
    pattern: &[WeightedState],
    seed: u64,
) -> Vec<(BlockPos, String)> {
    if pattern.is_empty() {
        return Vec::new();
    }
    if pattern.len() == 1 {
        let state = &pattern[0].state;
        return positions.into_iter().map(|p| (p.wit(), state.clone())).collect();
    }
    let total: f64 = pattern.iter().map(|w| w.weight).sum();
    let mut rng = SplitMix64::new(seed);
    let mut out = Vec::with_capacity(positions.len());
    for pos in positions {
        let mut pick = rng.next_f64() * total;
        let mut chosen = &pattern[pattern.len() - 1].state;
        for entry in pattern {
            if pick < entry.weight {
                chosen = &entry.state;
                break;
            }
            pick -= entry.weight;
        }
        out.push((pos.wit(), chosen.clone()));
    }
    out
}

/// Tile `clip` across `positions` relative to `origin` using Euclidean modulo
/// so negative coordinates wrap seamlessly.
pub fn assign_clipboard(
    positions: Vec<Pos>,
    clip: &ClipboardVolume,
    origin: Pos,
) -> Result<Vec<(BlockPos, String)>, String> {
    if clip.width <= 0 || clip.height <= 0 || clip.length <= 0 {
        return Err("Clipboard is empty.".into());
    }
    let w = clip.width as usize;
    let h = clip.height as usize;
    let l = clip.length as usize;
    let expected = w.checked_mul(h).and_then(|v| v.checked_mul(l)).ok_or("Clipboard dimensions overflow.")?;
    if clip.cells.len() != expected {
        return Err("Clipboard cell buffer does not match its dimensions.".into());
    }
    if clip.palette.is_empty() {
        return Err("Clipboard palette is empty.".into());
    }
    let mut out = Vec::with_capacity(positions.len());
    for pos in positions {
        let cx = (i64::from(pos.x) - i64::from(origin.x)).rem_euclid(i64::from(clip.width)) as usize;
        let cy = (i64::from(pos.y) - i64::from(origin.y)).rem_euclid(i64::from(clip.height)) as usize;
        let cz = (i64::from(pos.z) - i64::from(origin.z)).rem_euclid(i64::from(clip.length)) as usize;
        let cell_idx = cx + cz * w + cy * w * l;
        let pal_idx = usize::from(clip.cells[cell_idx]);
        let state = clip
            .palette
            .get(pal_idx)
            .ok_or("Clipboard cell references out-of-range palette entry.")?;
        out.push((pos.wit(), state.clone()));
    }
    Ok(out)
}

/// Apply either a weighted pattern or a tiled `#clipboard` pattern across `positions`.
pub fn apply_pattern(
    positions: Vec<Pos>,
    pattern: &Pattern,
    origin: Pos,
    seed: u64,
    clipboard: Option<&ClipboardVolume>,
) -> Result<Vec<(BlockPos, String)>, String> {
    match pattern {
        Pattern::Weighted(ws) => Ok(assign_pattern(positions, ws, seed)),
        Pattern::Clipboard => {
            let clip = clipboard.ok_or("Nothing copied yet (use //copy).")?;
            assign_clipboard(positions, clip, origin)
        }
    }
}

/// Effective block cap for `SetBlocks` jobs.
pub fn effective_cap(config_max_blocks: u64) -> u64 {
    config_max_blocks.min(MAX_SET_BLOCKS)
}

/// Parse a sphere radius specification: `<r>` or `<rx>,<ry>,<rz>`.
pub fn parse_sphere_radii(text: &str) -> Result<(f64, f64, f64), String> {
    let parts: Vec<&str> = text.split(',').collect();
    let parse_r = |s: &str| -> Result<f64, String> {
        let r: f64 = s.parse().map_err(|_| format!("Invalid radius '{s}'."))?;
        if !r.is_finite() || r < 0.0 {
            return Err(format!("Radius must be non-negative: '{s}'."));
        }
        if r > MAX_RADIUS {
            return Err(format!("Radius {r} exceeds the maximum ({MAX_RADIUS})."));
        }
        Ok(r)
    };
    match parts.as_slice() {
        [r] => {
            let r = parse_r(r)?;
            Ok((r, r, r))
        }
        [rx, ry, rz] => Ok((parse_r(rx)?, parse_r(ry)?, parse_r(rz)?)),
        _ => Err("Radius must be '<r>' or '<rx>,<ry>,<rz>'.".into()),
    }
}

/// Parse a cylinder radius specification: `<r>` or `<rx>,<rz>`.
pub fn parse_cyl_radii(text: &str) -> Result<(f64, f64), String> {
    let parts: Vec<&str> = text.split(',').collect();
    let parse_r = |s: &str| -> Result<f64, String> {
        let r: f64 = s.parse().map_err(|_| format!("Invalid radius '{s}'."))?;
        if !r.is_finite() || r < 0.0 {
            return Err(format!("Radius must be non-negative: '{s}'."));
        }
        if r > MAX_RADIUS {
            return Err(format!("Radius {r} exceeds the maximum ({MAX_RADIUS})."));
        }
        Ok(r)
    };
    match parts.as_slice() {
        [r] => {
            let r = parse_r(r)?;
            Ok((r, r))
        }
        [rx, rz] => Ok((parse_r(rx)?, parse_r(rz)?)),
        _ => Err("Radius must be '<r>' or '<rx>,<rz>'.".into()),
    }
}

/// The 4 vertical outer walls of the normalized box `min..=max`.
pub fn walls(min: Pos, max: Pos, cap: u64) -> Result<Vec<Pos>, String> {
    let w = (max.x as i64 - min.x as i64 + 1) as u64;
    let h = (max.y as i64 - min.y as i64 + 1) as u64;
    let l = (max.z as i64 - min.z as i64 + 1) as u64;
    let per_layer = if w <= 2 || l <= 2 {
        w.checked_mul(l).unwrap_or(u64::MAX)
    } else {
        w.checked_mul(l)
            .and_then(|area| area.checked_sub((w - 2).checked_mul(l - 2)?))
            .unwrap_or(u64::MAX)
    };
    let count = per_layer.checked_mul(h).unwrap_or(u64::MAX);
    if count > cap {
        return Err(format!("Too many blocks in walls: {count} (max {cap})."));
    }
    let mut out = Vec::with_capacity(count as usize);
    for y in min.y..=max.y {
        for z in min.z..=max.z {
            if z == min.z || z == max.z {
                for x in min.x..=max.x {
                    out.push(Pos { x, y, z });
                }
            } else {
                out.push(Pos { x: min.x, y, z });
                if max.x != min.x {
                    out.push(Pos { x: max.x, y, z });
                }
            }
        }
    }
    Ok(out)
}

/// All 6 outer faces (hollow shell) of the normalized box `min..=max`.
pub fn faces(min: Pos, max: Pos, cap: u64) -> Result<Vec<Pos>, String> {
    let w = (max.x as i64 - min.x as i64 + 1) as u64;
    let h = (max.y as i64 - min.y as i64 + 1) as u64;
    let l = (max.z as i64 - min.z as i64 + 1) as u64;
    let total = w.checked_mul(h).and_then(|v| v.checked_mul(l)).unwrap_or(u64::MAX);
    let count = if w <= 2 || h <= 2 || l <= 2 {
        total
    } else {
        let inner = (w - 2)
            .checked_mul(h - 2)
            .and_then(|v| v.checked_mul(l - 2))
            .unwrap_or(u64::MAX);
        total.saturating_sub(inner)
    };
    if count > cap {
        return Err(format!("Too many blocks in faces: {count} (max {cap})."));
    }
    let mut out = Vec::with_capacity(count as usize);
    for y in min.y..=max.y {
        let y_edge = y == min.y || y == max.y;
        for z in min.z..=max.z {
            if y_edge || z == min.z || z == max.z {
                for x in min.x..=max.x {
                    out.push(Pos { x, y, z });
                }
            } else {
                out.push(Pos { x: min.x, y, z });
                if max.x != min.x {
                    out.push(Pos { x: max.x, y, z });
                }
            }
        }
    }
    Ok(out)
}

/// Filled or hollow ellipsoid centered at `center` with radii `(rx, ry, rz)`.
pub fn sphere(center: Pos, rx: f64, ry: f64, rz: f64, hollow: bool, cap: u64) -> Result<Vec<Pos>, String> {
    let rx_e = rx + 0.5;
    let ry_e = ry + 0.5;
    let rz_e = rz + 0.5;
    let inv_rx2 = 1.0 / (rx_e * rx_e);
    let inv_ry2 = 1.0 / (ry_e * ry_e);
    let inv_rz2 = 1.0 / (rz_e * rz_e);

    let inside = |dx: i32, dy: i32, dz: i32| -> bool {
        let x = dx as f64;
        let y = dy as f64;
        let z = dz as f64;
        x * x * inv_rx2 + y * y * inv_ry2 + z * z * inv_rz2 <= 1.0
    };

    let ceil_x = rx.ceil() as i32;
    let ceil_y = ry.ceil() as i32;
    let ceil_z = rz.ceil() as i32;

    let mut out = Vec::new();
    for dy in -ceil_y..=ceil_y {
        let Some(y) = center.y.checked_add(dy) else {
            return Err("Sphere coordinate overflow.".into());
        };
        for dz in -ceil_z..=ceil_z {
            let Some(z) = center.z.checked_add(dz) else {
                return Err("Sphere coordinate overflow.".into());
            };
            for dx in -ceil_x..=ceil_x {
                if !inside(dx, dy, dz) {
                    continue;
                }
                if hollow
                    && inside(dx + 1, dy, dz)
                    && inside(dx - 1, dy, dz)
                    && inside(dx, dy + 1, dz)
                    && inside(dx, dy - 1, dz)
                    && inside(dx, dy, dz + 1)
                    && inside(dx, dy, dz - 1)
                {
                    continue;
                }
                if out.len() as u64 >= cap {
                    return Err(format!("Too many blocks in sphere (max {cap})."));
                }
                let Some(x) = center.x.checked_add(dx) else {
                    return Err("Sphere coordinate overflow.".into());
                };
                out.push(Pos { x, y, z });
            }
        }
    }
    Ok(out)
}

/// Filled or hollow cylinder centered at `center` with radii `(rx, rz)` and `height`
/// (positive builds upward `0..height`, negative builds downward `(height + 1)..=0`).
pub fn cylinder(center: Pos, rx: f64, rz: f64, height: i32, hollow: bool, cap: u64) -> Result<Vec<Pos>, String> {
    if height == 0 {
        return Err("Cylinder height must be non-zero.".into());
    }
    if height.unsigned_abs() > MAX_CYL_HEIGHT as u32 {
        return Err(format!("Cylinder height exceeds the maximum ({MAX_CYL_HEIGHT})."));
    }

    let rx_e = rx + 0.5;
    let rz_e = rz + 0.5;
    let inv_rx2 = 1.0 / (rx_e * rx_e);
    let inv_rz2 = 1.0 / (rz_e * rz_e);

    let inside = |dx: i32, dz: i32| -> bool {
        let x = dx as f64;
        let z = dz as f64;
        x * x * inv_rx2 + z * z * inv_rz2 <= 1.0
    };

    let ceil_x = rx.ceil() as i32;
    let ceil_z = rz.ceil() as i32;

    let mut ring = Vec::new();
    for dz in -ceil_z..=ceil_z {
        for dx in -ceil_x..=ceil_x {
            if !inside(dx, dz) {
                continue;
            }
            if hollow
                && inside(dx + 1, dz)
                && inside(dx - 1, dz)
                && inside(dx, dz + 1)
                && inside(dx, dz - 1)
            {
                continue;
            }
            ring.push((dx, dz));
        }
    }

    let layers = height.unsigned_abs() as u64;
    let total = (ring.len() as u64).checked_mul(layers).unwrap_or(u64::MAX);
    if total > cap {
        return Err(format!("Too many blocks in cylinder: {total} (max {cap})."));
    }

    let y_range = if height > 0 { 0..height } else { (height + 1)..1 };
    let mut out = Vec::with_capacity(total as usize);
    for dy in y_range {
        let Some(y) = center.y.checked_add(dy) else {
            return Err("Cylinder coordinate overflow.".into());
        };
        for &(dx, dz) in &ring {
            let (Some(x), Some(z)) = (center.x.checked_add(dx), center.z.checked_add(dz)) else {
                return Err("Cylinder coordinate overflow.".into());
            };
            out.push(Pos { x, y, z });
        }
    }
    Ok(out)
}

/// Filled or hollow cone centered at `center` with base radii `(rx, rz)` and `height`
/// (positive tapers upward `0..height`, negative tapers downward `(height + 1)..=0`).
pub fn cone(center: Pos, rx: f64, rz: f64, height: i32, hollow: bool, cap: u64) -> Result<Vec<Pos>, String> {
    if height == 0 {
        return Err("Cone height must be non-zero.".into());
    }
    if height.unsigned_abs() > MAX_CYL_HEIGHT as u32 {
        return Err(format!("Cone height exceeds the maximum ({MAX_CYL_HEIGHT})."));
    }

    let layers = height.unsigned_abs() as f64;
    let y_range = if height > 0 { 0..height } else { (height + 1)..1 };
    let mut out = Vec::new();

    for dy in y_range {
        let Some(y) = center.y.checked_add(dy) else {
            return Err("Cone coordinate overflow.".into());
        };
        let step = if height > 0 { dy as f64 } else { (-dy) as f64 };
        let scale = (1.0 - step / layers).max(0.0);
        let lrx = rx * scale;
        let lrz = rz * scale;
        let rx_e = lrx + 0.5;
        let rz_e = lrz + 0.5;
        let inv_rx2 = 1.0 / (rx_e * rx_e);
        let inv_rz2 = 1.0 / (rz_e * rz_e);

        let inside = |dx: i32, dz: i32| -> bool {
            let x = dx as f64;
            let z = dz as f64;
            x * x * inv_rx2 + z * z * inv_rz2 <= 1.0
        };

        let ceil_x = lrx.ceil() as i32;
        let ceil_z = lrz.ceil() as i32;
        for dz in -ceil_z..=ceil_z {
            let Some(z) = center.z.checked_add(dz) else {
                return Err("Cone coordinate overflow.".into());
            };
            for dx in -ceil_x..=ceil_x {
                if !inside(dx, dz) {
                    continue;
                }
                if hollow
                    && inside(dx + 1, dz)
                    && inside(dx - 1, dz)
                    && inside(dx, dz + 1)
                    && inside(dx, dz - 1)
                {
                    continue;
                }
                if out.len() as u64 >= cap {
                    return Err(format!("Too many blocks in cone (max {cap})."));
                }
                let Some(x) = center.x.checked_add(dx) else {
                    return Err("Cone coordinate overflow.".into());
                };
                out.push(Pos { x, y, z });
            }
        }
    }
    Ok(out)
}

/// Filled or hollow square pyramid centered at `center` with height `size`
/// (layer `dy = 0..size` has half-width `size - 1 - dy`).
pub fn pyramid(center: Pos, size: i32, hollow: bool, cap: u64) -> Result<Vec<Pos>, String> {
    if size <= 0 {
        return Err("Pyramid size must be at least 1.".into());
    }
    if size > MAX_PYRAMID_SIZE {
        return Err(format!("Pyramid size exceeds the maximum ({MAX_PYRAMID_SIZE})."));
    }

    let mut total: u64 = 0;
    for dy in 0..size {
        let r = (size - 1 - dy) as u64;
        let layer = if hollow {
            if r == 0 { 1 } else { 8 * r }
        } else {
            let side = 2 * r + 1;
            side * side
        };
        total = total.saturating_add(layer);
    }
    if total > cap {
        return Err(format!("Too many blocks in pyramid: {total} (max {cap})."));
    }

    let mut out = Vec::with_capacity(total as usize);
    for dy in 0..size {
        let Some(y) = center.y.checked_add(dy) else {
            return Err("Pyramid coordinate overflow.".into());
        };
        let r = size - 1 - dy;
        for dz in -r..=r {
            let Some(z) = center.z.checked_add(dz) else {
                return Err("Pyramid coordinate overflow.".into());
            };
            if !hollow || dz == -r || dz == r {
                for dx in -r..=r {
                    let Some(x) = center.x.checked_add(dx) else {
                        return Err("Pyramid coordinate overflow.".into());
                    };
                    out.push(Pos { x, y, z });
                }
            } else {
                let (Some(x_min), Some(x_max)) = (center.x.checked_sub(r), center.x.checked_add(r)) else {
                    return Err("Pyramid coordinate overflow.".into());
                };
                out.push(Pos { x: x_min, y, z });
                if r != 0 {
                    out.push(Pos { x: x_max, y, z });
                }
            }
        }
    }
    Ok(out)
}

/// Geometric center block(s) of the normalized box `min..=max` (1, 2, 4, or 8
/// blocks depending on whether each axis has odd or even extent).
pub fn center(min: Pos, max: Pos) -> Vec<Pos> {
    let axis = |lo: i32, hi: i32| -> Vec<i32> {
        let sum = i64::from(lo) + i64::from(hi);
        let mid = sum.div_euclid(2) as i32;
        if sum.rem_euclid(2) == 0 {
            vec![mid]
        } else {
            vec![mid, mid + 1]
        }
    };
    let xs = axis(min.x, max.x);
    let ys = axis(min.y, max.y);
    let zs = axis(min.z, max.z);
    let mut out = Vec::with_capacity(xs.len() * ys.len() * zs.len());
    for &y in &ys {
        for &z in &zs {
            for &x in &xs {
                out.push(Pos { x, y, z });
            }
        }
    }
    out
}

/// 3D rasterized line segment from `from` to `to` with optional spherical
/// `thickness` radius (`0` = 1-block-wide centerline).
pub fn line(from: Pos, to: Pos, thickness: i32, cap: u64) -> Result<Vec<Pos>, String> {
    if !(0..=MAX_LINE_THICKNESS).contains(&thickness) {
        return Err(format!("Line thickness must be between 0 and {MAX_LINE_THICKNESS}."));
    }
    let dx = i64::from(to.x) - i64::from(from.x);
    let dy = i64::from(to.y) - i64::from(from.y);
    let dz = i64::from(to.z) - i64::from(from.z);
    let steps = dx.abs().max(dy.abs()).max(dz.abs()) as u64;
    if steps.saturating_add(1) > cap {
        return Err(format!("Too many blocks in line (max {cap})."));
    }

    let mut offsets: Vec<(i32, i32, i32)> = Vec::new();
    if thickness == 0 {
        offsets.push((0, 0, 0));
    } else {
        let r_e = f64::from(thickness) + 0.5;
        let r2 = r_e * r_e;
        for oy in -thickness..=thickness {
            for oz in -thickness..=thickness {
                for ox in -thickness..=thickness {
                    let d2 = f64::from(ox * ox + oy * oy + oz * oz);
                    if d2 <= r2 {
                        offsets.push((ox, oy, oz));
                    }
                }
            }
        }
    }

    let mut out = Vec::with_capacity((steps + 1) as usize);
    let mut seen: HashSet<(i32, i32, i32)> = if thickness > 0 {
        HashSet::new()
    } else {
        HashSet::with_capacity(0)
    };

    for i in 0..=steps {
        let t = if steps == 0 { 0.0 } else { i as f64 / steps as f64 };
        let cx = (f64::from(from.x) + (dx as f64) * t).round() as i64;
        let cy = (f64::from(from.y) + (dy as f64) * t).round() as i64;
        let cz = (f64::from(from.z) + (dz as f64) * t).round() as i64;
        let (Ok(cx), Ok(cy), Ok(cz)) = (i32::try_from(cx), i32::try_from(cy), i32::try_from(cz)) else {
            return Err("Line coordinate overflow.".into());
        };
        if thickness == 0 {
            out.push(Pos { x: cx, y: cy, z: cz });
        } else {
            for &(ox, oy, oz) in &offsets {
                let (Some(x), Some(y), Some(z)) = (cx.checked_add(ox), cy.checked_add(oy), cz.checked_add(oz)) else {
                    return Err("Line coordinate overflow.".into());
                };
                if seen.insert((x, y, z)) {
                    if out.len() as u64 >= cap {
                        return Err(format!("Too many blocks in line (max {cap})."));
                    }
                    out.push(Pos { x, y, z });
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn walls_and_faces_counts_and_uniqueness() {
        let min = Pos { x: 0, y: 0, z: 0 };
        let max = Pos { x: 3, y: 2, z: 4 }; // 4x3x5 = 60

        // Walls: perimeter of 4x5 is 20 - (2*3) = 14 per layer, * 3 layers = 42.
        let w = walls(min, max, 1000).unwrap();
        assert_eq!(w.len(), 42);
        let unique_w: HashSet<(i32, i32, i32)> = w.iter().map(|p| (p.x, p.y, p.z)).collect();
        assert_eq!(unique_w.len(), 42);

        // Faces: 60 - (2*1*3) = 54.
        let f = faces(min, max, 1000).unwrap();
        assert_eq!(f.len(), 54);
        let unique_f: HashSet<(i32, i32, i32)> = f.iter().map(|p| (p.x, p.y, p.z)).collect();
        assert_eq!(unique_f.len(), 54);

        // 1x1x1 degenerate box.
        let single = Pos { x: 5, y: 5, z: 5 };
        assert_eq!(walls(single, single, 10).unwrap(), vec![single]);
        assert_eq!(faces(single, single, 10).unwrap(), vec![single]);

        // Cap enforcement.
        assert!(walls(min, max, 41).is_err());
        assert!(faces(min, max, 53).is_err());
    }

    #[test]
    fn sphere_solid_hollow_and_caps() {
        let c = Pos { x: 10, y: 64, z: -5 };
        // Radius 0 is just the center block.
        assert_eq!(sphere(c, 0.0, 0.0, 0.0, false, 10).unwrap(), vec![c]);
        assert_eq!(sphere(c, 0.0, 0.0, 0.0, true, 10).unwrap(), vec![c]);

        let solid = sphere(c, 3.0, 3.0, 3.0, false, 10_000).unwrap();
        let hollow = sphere(c, 3.0, 3.0, 3.0, true, 10_000).unwrap();
        assert!(hollow.len() < solid.len());
        assert!(!hollow.contains(&c), "hollow sphere of radius 3 must not contain center");
        assert!(solid.contains(&c));

        // Cap enforcement stops generation cleanly.
        assert!(sphere(c, 5.0, 5.0, 5.0, false, 10).is_err());
    }

    #[test]
    fn cylinder_positive_negative_and_hollow() {
        let c = Pos { x: 0, y: 64, z: 0 };
        let solid = cylinder(c, 2.0, 2.0, 3, false, 10_000).unwrap();
        let hollow = cylinder(c, 2.0, 2.0, 3, true, 10_000).unwrap();
        assert!(hollow.len() < solid.len());
        assert_eq!(solid.iter().map(|p| p.y).min(), Some(64));
        assert_eq!(solid.iter().map(|p| p.y).max(), Some(66));

        let down = cylinder(c, 1.0, 1.0, -3, false, 10_000).unwrap();
        assert_eq!(down.iter().map(|p| p.y).min(), Some(62));
        assert_eq!(down.iter().map(|p| p.y).max(), Some(64));

        assert!(cylinder(c, 2.0, 2.0, 0, false, 100).is_err());
        assert!(cylinder(c, 2.0, 2.0, 1000, false, 100_000).is_err());
    }

    #[test]
    fn parse_radii_validates_bounds() {
        assert_eq!(parse_sphere_radii("5").unwrap(), (5.0, 5.0, 5.0));
        assert_eq!(parse_sphere_radii("3,4.5,6").unwrap(), (3.0, 4.5, 6.0));
        assert!(parse_sphere_radii("-1").is_err());
        assert!(parse_sphere_radii("200").is_err());
        assert!(parse_sphere_radii("1,2").is_err());

        assert_eq!(parse_cyl_radii("4").unwrap(), (4.0, 4.0));
        assert_eq!(parse_cyl_radii("4,7.5").unwrap(), (4.0, 7.5));
        assert!(parse_cyl_radii("1,2,3").is_err());
    }

    #[test]
    fn assign_pattern_is_deterministic_and_respects_weights() {
        let positions: Vec<Pos> = (0..1000).map(|x| Pos { x, y: 0, z: 0 }).collect();
        let pat = vec![
            WeightedState { weight: 75.0, state: "stone".into() },
            WeightedState { weight: 25.0, state: "dirt".into() },
        ];
        let a = assign_pattern(positions.clone(), &pat, 42);
        let b = assign_pattern(positions, &pat, 42);
        assert_eq!(a.len(), 1000);
        assert_eq!(
            a.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
            b.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
        );
        let stones = a.iter().filter(|(_, s)| s == "stone").count();
        assert!((700..=800).contains(&stones), "expected ~750 stones, got {stones}");
    }

    #[test]
    fn pyramid_solid_hollow_and_bounds() {
        let c = Pos { x: 0, y: 64, z: 0 };
        // Size 1 -> single apex block.
        assert_eq!(pyramid(c, 1, false, 100).unwrap(), vec![c]);
        assert_eq!(pyramid(c, 1, true, 100).unwrap(), vec![c]);

        // Size 3: layers 5x5 (25) + 3x3 (9) + 1x1 (1) = 35 solid.
        // Hollow: 16 + 8 + 1 = 25.
        let solid = pyramid(c, 3, false, 1000).unwrap();
        let hollow = pyramid(c, 3, true, 1000).unwrap();
        assert_eq!(solid.len(), 35);
        assert_eq!(hollow.len(), 25);
        assert_eq!(solid.iter().map(|p| p.y).max(), Some(66));
        assert!(!hollow.contains(&c), "hollow pyramid base interior must be empty");
        assert!(hollow.contains(&Pos { x: 0, y: 66, z: 0 }), "hollow pyramid keeps apex");

        let unique: HashSet<(i32, i32, i32)> = hollow.iter().map(|p| (p.x, p.y, p.z)).collect();
        assert_eq!(unique.len(), 25);

        assert!(pyramid(c, 0, false, 100).is_err());
        assert!(pyramid(c, MAX_PYRAMID_SIZE + 1, false, 1_000_000).is_err());
        assert!(pyramid(c, 3, false, 34).is_err());
    }

    #[test]
    fn center_handles_odd_even_and_negative_axes() {
        // 3x3x3 -> 1 center block.
        assert_eq!(
            center(Pos { x: 0, y: 0, z: 0 }, Pos { x: 2, y: 2, z: 2 }),
            vec![Pos { x: 1, y: 1, z: 1 }]
        );
        // 4x3x3 -> 2 center blocks along X.
        assert_eq!(
            center(Pos { x: -4, y: 0, z: 0 }, Pos { x: -1, y: 2, z: 2 }),
            vec![Pos { x: -3, y: 1, z: 1 }, Pos { x: -2, y: 1, z: 1 }]
        );
        // 2x2x2 -> 8 center blocks.
        let eight = center(Pos { x: 0, y: 0, z: 0 }, Pos { x: 1, y: 1, z: 1 });
        assert_eq!(eight.len(), 8);
        // Extreme i32 bounds do not overflow.
        let extreme = center(
            Pos { x: i32::MIN, y: i32::MIN, z: i32::MIN },
            Pos { x: i32::MAX, y: i32::MAX, z: i32::MAX },
        );
        assert_eq!(extreme.len(), 8);
    }

    #[test]
    fn line_connects_endpoints_with_optional_thickness_and_caps() {
        let a = Pos { x: 0, y: 0, z: 0 };
        let b = Pos { x: 4, y: 2, z: 0 };
        let thin = line(a, b, 0, 100).unwrap();
        assert_eq!(thin.len(), 5);
        assert_eq!(thin.first(), Some(&a));
        assert_eq!(thin.last(), Some(&b));

        // Same start and end produces 1 block.
        assert_eq!(line(a, a, 0, 10).unwrap(), vec![a]);

        // Thick line has unique positions and is larger than thin line.
        let thick = line(a, b, 1, 10_000).unwrap();
        assert!(thick.len() > thin.len());
        let unique: HashSet<(i32, i32, i32)> = thick.iter().map(|p| (p.x, p.y, p.z)).collect();
        assert_eq!(unique.len(), thick.len());

        // Bounds & cap checks.
        assert!(line(a, b, -1, 100).is_err());
        assert!(line(a, b, MAX_LINE_THICKNESS + 1, 100).is_err());
        assert!(line(a, b, 0, 4).is_err());
        assert!(line(a, b, 1, 10).is_err());
    }

    #[test]
    fn assign_clipboard_tiles_with_negative_offsets_and_validates_volume() {
        // 2x1x2 checkerboard clipboard: (0,0,0)=stone, (1,0,0)=dirt, (0,0,1)=dirt, (1,0,1)=stone
        let clip = ClipboardVolume {
            width: 2,
            height: 1,
            length: 2,
            offset: BlockPos { x: 0, y: 0, z: 0 },
            palette: vec!["minecraft:stone".into(), "minecraft:dirt".into()],
            cells: vec![0, 1, 1, 0],
            block_entities: Vec::new(),
        };
        let origin = Pos { x: 0, y: 64, z: 0 };
        let positions = vec![
            Pos { x: -1, y: 63, z: -1 }, // rem_euclid -> (1, 0, 1) -> stone
            Pos { x: -1, y: 64, z: 0 },  // rem_euclid -> (1, 0, 0) -> dirt
            Pos { x: 2, y: 65, z: 2 },   // rem_euclid -> (0, 0, 0) -> stone
            Pos { x: 2, y: 65, z: 3 },   // rem_euclid -> (0, 0, 1) -> dirt
        ];
        let assigned = assign_clipboard(positions, &clip, origin).unwrap();
        let states: Vec<&str> = assigned.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(
            states,
            vec!["minecraft:stone", "minecraft:dirt", "minecraft:stone", "minecraft:dirt"]
        );

        let mut bad = clip.clone();
        bad.width = 0;
        assert!(assign_clipboard(vec![origin], &bad, origin).is_err());
    }

    #[test]
    fn cone_solid_hollow_inverted_and_caps() {
        let c = Pos { x: 0, y: 64, z: 0 };
        let solid = cone(c, 3.0, 3.0, 4, false, 10_000).unwrap();
        let hollow = cone(c, 3.0, 3.0, 4, true, 10_000).unwrap();
        assert!(!solid.is_empty());
        assert!(hollow.len() < solid.len());
        // Base is at y=64 and apex is at y=67 with fewer blocks than base.
        let base_count = solid.iter().filter(|p| p.y == 64).count();
        let top_count = solid.iter().filter(|p| p.y == 67).count();
        assert!(base_count > top_count);
        assert!(top_count >= 1);
        assert!(solid.contains(&Pos { x: 0, y: 67, z: 0 }));

        // Negative height builds inverted cone from y=61..=64 with widest layer at y=64.
        let inv = cone(c, 3.0, 3.0, -4, false, 10_000).unwrap();
        assert_eq!(inv.len(), solid.len());
        let inv_top = inv.iter().filter(|p| p.y == 64).count();
        let inv_bot = inv.iter().filter(|p| p.y == 61).count();
        assert_eq!(inv_top, base_count);
        assert_eq!(inv_bot, top_count);

        // Zero height, excessive height, and cap enforcement.
        assert!(cone(c, 3.0, 3.0, 0, false, 100).is_err());
        assert!(cone(c, 3.0, 3.0, MAX_CYL_HEIGHT + 1, false, 100).is_err());
        assert!(cone(c, 3.0, 3.0, 4, false, 5).is_err());
    }
}
