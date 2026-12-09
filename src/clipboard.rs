//! Clipboard transformations (`//flip [direction]`).
//!
//! Mirrors a `ClipboardVolume` along X (east/west), Y (up/down), or Z
//! (north/south), updating cell order, origin offset, block-entity relative
//! coordinates, and directional block-state properties in the palette.

use crate::bindings::beichenmc::plugin::region_jobs::ClipboardVolume;
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::selection::Direction;

/// Axis along which a clipboard is mirrored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn from_direction(dir: Direction) -> Self {
        match dir {
            Direction::East | Direction::West => Axis::X,
            Direction::Up | Direction::Down => Axis::Y,
            Direction::North | Direction::South => Axis::Z,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Axis::X => "east-west",
            Axis::Y => "up-down",
            Axis::Z => "north-south",
        }
    }
}

/// Mirror `clip` across the copy origin along `axis`.
pub fn flip(clip: &ClipboardVolume, axis: Axis) -> Result<ClipboardVolume, String> {
    if clip.width <= 0 || clip.height <= 0 || clip.length <= 0 {
        return Err("Clipboard has non-positive dimensions.".into());
    }
    let w = clip.width as usize;
    let h = clip.height as usize;
    let l = clip.length as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(l))
        .ok_or("Clipboard dimensions overflow.")?;
    if clip.cells.len() != expected {
        return Err(format!("Clipboard cell count {} does not match {}x{}x{}.", clip.cells.len(), w, h, l));
    }

    let mut cells = vec![0u16; expected];
    for y in 0..h {
        let ny = if axis == Axis::Y { h - 1 - y } else { y };
        for z in 0..l {
            let nz = if axis == Axis::Z { l - 1 - z } else { z };
            for x in 0..w {
                let nx = if axis == Axis::X { w - 1 - x } else { x };
                let src = x + z * w + y * w * l;
                let dst = nx + nz * w + ny * w * l;
                cells[dst] = clip.cells[src];
            }
        }
    }

    let offset = match axis {
        Axis::X => BlockPos {
            x: -(clip.offset.x.saturating_add(clip.width - 1)),
            y: clip.offset.y,
            z: clip.offset.z,
        },
        Axis::Y => BlockPos {
            x: clip.offset.x,
            y: -(clip.offset.y.saturating_add(clip.height - 1)),
            z: clip.offset.z,
        },
        Axis::Z => BlockPos {
            x: clip.offset.x,
            y: clip.offset.y,
            z: -(clip.offset.z.saturating_add(clip.length - 1)),
        },
    };

    let palette = clip.palette.iter().map(|s| flip_block_state(s, axis)).collect();

    let block_entities = clip
        .block_entities
        .iter()
        .map(|(pos, nbt)| {
            let flipped = BlockPos {
                x: if axis == Axis::X { clip.width - 1 - pos.x } else { pos.x },
                y: if axis == Axis::Y { clip.height - 1 - pos.y } else { pos.y },
                z: if axis == Axis::Z { clip.length - 1 - pos.z } else { pos.z },
            };
            (flipped, nbt.clone())
        })
        .collect();

    Ok(ClipboardVolume {
        width: clip.width,
        height: clip.height,
        length: clip.length,
        offset,
        palette,
        cells,
        block_entities,
    })
}

/// Mirror directional properties of a block state string (`name[k=v,...]`).
pub fn flip_block_state(state: &str, axis: Axis) -> String {
    let Some(open) = state.find('[') else {
        return state.to_string();
    };
    if !state.ends_with(']') {
        return state.to_string();
    }
    let name = &state[..open];
    let body = &state[open + 1..state.len() - 1];
    if body.is_empty() {
        return state.to_string();
    }

    let mut props: Vec<(String, String)> = Vec::new();
    for pair in body.split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            return state.to_string();
        };
        let (nk, nv) = flip_property(k, v, axis);
        props.push((nk, nv));
    }
    props.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::with_capacity(state.len());
    out.push_str(name);
    out.push('[');
    for (i, (k, v)) in props.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out.push(']');
    out
}

fn flip_cardinal(v: &str, axis: Axis) -> &str {
    match (axis, v) {
        (Axis::X, "east") => "west",
        (Axis::X, "west") => "east",
        (Axis::Z, "north") => "south",
        (Axis::Z, "south") => "north",
        (Axis::Y, "up") => "down",
        (Axis::Y, "down") => "up",
        _ => v,
    }
}

fn flip_property(key: &str, val: &str, axis: Axis) -> (String, String) {
    // Directional connection keys on fences, panes, walls, redstone, vines, mushrooms.
    match (axis, key) {
        (Axis::X, "east") => return ("west".into(), val.into()),
        (Axis::X, "west") => return ("east".into(), val.into()),
        (Axis::Z, "north") => return ("south".into(), val.into()),
        (Axis::Z, "south") => return ("north".into(), val.into()),
        (Axis::Y, "up") => return ("down".into(), val.into()),
        (Axis::Y, "down") => return ("up".into(), val.into()),
        _ => {}
    }

    let new_val: String = match key {
        "facing" | "vertical_direction" => flip_cardinal(val, axis).into(),
        "half" if axis == Axis::Y => match val {
            "top" => "bottom",
            "bottom" => "top",
            "upper" => "lower",
            "lower" => "upper",
            other => other,
        }
        .into(),
        "face" | "attachment" if axis == Axis::Y => match val {
            "ceiling" => "floor",
            "floor" => "ceiling",
            other => other,
        }
        .into(),
        "hinge" if axis != Axis::Y => match val {
            "left" => "right",
            "right" => "left",
            other => other,
        }
        .into(),
        "type" => match (axis, val) {
            (Axis::Y, "top") => "bottom",
            (Axis::Y, "bottom") => "top",
            (Axis::X | Axis::Z, "left") => "right",
            (Axis::X | Axis::Z, "right") => "left",
            (_, other) => other,
        }
        .into(),
        "shape" => match (axis, val) {
            // Stairs
            (Axis::X | Axis::Z, "inner_left") => "inner_right",
            (Axis::X | Axis::Z, "inner_right") => "inner_left",
            (Axis::X | Axis::Z, "outer_left") => "outer_right",
            (Axis::X | Axis::Z, "outer_right") => "outer_left",
            // Rails
            (Axis::X, "ascending_east") => "ascending_west",
            (Axis::X, "ascending_west") => "ascending_east",
            (Axis::X, "south_east") => "south_west",
            (Axis::X, "south_west") => "south_east",
            (Axis::X, "north_east") => "north_west",
            (Axis::X, "north_west") => "north_east",
            (Axis::Z, "ascending_north") => "ascending_south",
            (Axis::Z, "ascending_south") => "ascending_north",
            (Axis::Z, "south_east") => "north_east",
            (Axis::Z, "north_east") => "south_east",
            (Axis::Z, "south_west") => "north_west",
            (Axis::Z, "north_west") => "south_west",
            (_, other) => other,
        }
        .into(),
        "rotation" => match val.parse::<i32>() {
            Ok(r) if (0..16).contains(&r) => match axis {
                Axis::X => ((16 - r) % 16).to_string(),
                Axis::Z => (8 - r).rem_euclid(16).to_string(),
                Axis::Y => val.into(),
            },
            _ => val.into(),
        },
        "orientation" => match val.split_once('_') {
            Some((a, b)) => format!("{}_{}", flip_cardinal(a, axis), flip_cardinal(b, axis)),
            None => val.into(),
        },
        _ => val.into(),
    };

    (key.into(), new_val)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_clip() -> ClipboardVolume {
        // 3x2x2 clipboard (w=3, h=2, l=2), 12 cells.
        ClipboardVolume {
            width: 3,
            height: 2,
            length: 2,
            offset: BlockPos { x: 1, y: 0, z: -2 },
            palette: vec![
                "minecraft:air".into(),
                "minecraft:oak_stairs[facing=east,half=bottom,shape=outer_left]".into(),
                "minecraft:oak_fence[east=true,north=false,west=false]".into(),
            ],
            cells: vec![
                1, 0, 2, // y=0, z=0: x=0,1,2
                0, 1, 0, // y=0, z=1: x=0,1,2
                2, 0, 0, // y=1, z=0: x=0,1,2
                0, 0, 1, // y=1, z=1: x=0,1,2
            ],
            block_entities: vec![(BlockPos { x: 0, y: 1, z: 0 }, vec![1, 2, 3])],
        }
    }

    fn bp(p: BlockPos) -> (i32, i32, i32) {
        (p.x, p.y, p.z)
    }

    #[test]
    fn flip_x_reverses_cells_offset_entities_and_states() {
        let clip = sample_clip();
        let fx = flip(&clip, Axis::X).unwrap();
        // Original x spans [1..=3]; mirrored across origin spans [-3..=-1].
        assert_eq!(bp(fx.offset), (-3, 0, -2));
        // y=0, z=0 was [1, 0, 2] -> [2, 0, 1].
        assert_eq!(&fx.cells[0..3], &[2, 0, 1]);
        // Block entity at (0, 1, 0) moves to (2, 1, 0).
        assert_eq!(bp(fx.block_entities[0].0), (2, 1, 0));
        assert_eq!(
            fx.palette[1],
            "minecraft:oak_stairs[facing=west,half=bottom,shape=outer_right]"
        );
        assert_eq!(
            fx.palette[2],
            "minecraft:oak_fence[east=false,north=false,west=true]"
        );

        // Flipping twice is an involution.
        let back = flip(&fx, Axis::X).unwrap();
        assert_eq!(bp(back.offset), bp(clip.offset));
        assert_eq!(back.cells, clip.cells);
        assert_eq!(bp(back.block_entities[0].0), bp(clip.block_entities[0].0));
        assert_eq!(back.block_entities[0].1, clip.block_entities[0].1);
        assert_eq!(back.palette, clip.palette);
    }

    #[test]
    fn flip_y_and_z_are_involutions_and_mirror_properties() {
        let clip = sample_clip();
        let fy = flip(&clip, Axis::Y).unwrap();
        assert_eq!(bp(fy.offset), (1, -1, -2));
        assert_eq!(bp(fy.block_entities[0].0), (0, 0, 0));
        assert_eq!(
            fy.palette[1],
            "minecraft:oak_stairs[facing=east,half=top,shape=outer_left]"
        );
        assert_eq!(flip(&fy, Axis::Y).unwrap().cells, clip.cells);

        let fz = flip(&clip, Axis::Z).unwrap();
        // Original z spans [-2..=-1]; mirrored spans [1..=2].
        assert_eq!(bp(fz.offset), (1, 0, 1));
        assert_eq!(bp(fz.block_entities[0].0), (0, 1, 1));
        assert_eq!(flip(&fz, Axis::Z).unwrap().cells, clip.cells);
    }

    #[test]
    fn flip_block_state_handles_signs_rails_slabs_doors_and_jigsaws() {
        assert_eq!(
            flip_block_state("minecraft:oak_sign[rotation=4]", Axis::X),
            "minecraft:oak_sign[rotation=12]"
        );
        assert_eq!(
            flip_block_state("minecraft:oak_sign[rotation=2]", Axis::Z),
            "minecraft:oak_sign[rotation=6]"
        );
        assert_eq!(
            flip_block_state("minecraft:rail[shape=south_east]", Axis::X),
            "minecraft:rail[shape=south_west]"
        );
        assert_eq!(
            flip_block_state("minecraft:rail[shape=south_east]", Axis::Z),
            "minecraft:rail[shape=north_east]"
        );
        assert_eq!(
            flip_block_state("minecraft:stone_slab[type=top]", Axis::Y),
            "minecraft:stone_slab[type=bottom]"
        );
        assert_eq!(
            flip_block_state("minecraft:chest[facing=north,type=left]", Axis::X),
            "minecraft:chest[facing=north,type=right]"
        );
        assert_eq!(
            flip_block_state("minecraft:oak_door[facing=east,half=upper,hinge=left]", Axis::Y),
            "minecraft:oak_door[facing=east,half=lower,hinge=left]"
        );
        assert_eq!(
            flip_block_state("minecraft:jigsaw[orientation=north_up]", Axis::Z),
            "minecraft:jigsaw[orientation=south_up]"
        );
        assert_eq!(
            flip_block_state("minecraft:jigsaw[orientation=north_up]", Axis::Y),
            "minecraft:jigsaw[orientation=north_down]"
        );
    }
}
