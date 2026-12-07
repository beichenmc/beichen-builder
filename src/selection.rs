//! Selection geometry: positions, bounding boxes, directions, and selection
//! transformations (`//expand`, `//contract`, `//shift`, `//outset`, `//inset`).

use crate::bindings::beichenmc::plugin::types::BlockPos;

/// A block position (the host's `block-pos`, as the guest uses it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Pos {
    pub fn wit(self) -> BlockPos {
        BlockPos { x: self.x, y: self.y, z: self.z }
    }
}

/// Cardinal or vertical axis direction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    North,
    South,
    East,
    West,
    Up,
    Down,
}

impl Direction {
    pub fn unit(self) -> (i32, i32, i32) {
        match self {
            Direction::North => (0, 0, -1),
            Direction::South => (0, 0, 1),
            Direction::East => (1, 0, 0),
            Direction::West => (-1, 0, 0),
            Direction::Up => (0, 1, 0),
            Direction::Down => (0, -1, 0),
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Direction::North => Direction::South,
            Direction::South => Direction::North,
            Direction::East => Direction::West,
            Direction::West => Direction::East,
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Direction::North => "north",
            Direction::South => "south",
            Direction::East => "east",
            Direction::West => "west",
            Direction::Up => "up",
            Direction::Down => "down",
        }
    }

    /// Resolve the player's facing direction from Minecraft `(yaw, pitch)`.
    pub fn from_look(yaw: f32, pitch: f32) -> Self {
        if pitch <= -45.0 {
            return Direction::Up;
        }
        if pitch >= 45.0 {
            return Direction::Down;
        }
        Self::horizontal_from_yaw(yaw)
    }

    /// Resolve horizontal cardinal direction from Minecraft `yaw`.
    pub fn horizontal_from_yaw(yaw: f32) -> Self {
        let y = yaw.rem_euclid(360.0);
        if (45.0..135.0).contains(&y) {
            Direction::West
        } else if (135.0..225.0).contains(&y) {
            Direction::North
        } else if (225.0..315.0).contains(&y) {
            Direction::East
        } else {
            Direction::South
        }
    }

    /// 90° clockwise horizontal turn (looking from above).
    pub fn rotate_right(self) -> Self {
        match self {
            Direction::North => Direction::East,
            Direction::East => Direction::South,
            Direction::South => Direction::West,
            Direction::West => Direction::North,
            other => other,
        }
    }

    /// 90° counter-clockwise horizontal turn (looking from above).
    pub fn rotate_left(self) -> Self {
        match self {
            Direction::North => Direction::West,
            Direction::West => Direction::South,
            Direction::South => Direction::East,
            Direction::East => Direction::North,
            other => other,
        }
    }

    /// Parse a direction token (`n`/`north`, `s`/`south`, `e`/`east`, `w`/`west`,
    /// `u`/`up`, `d`/`down`, `me`/`f`/`forward`, `b`/`back`, `l`/`left`, `r`/`right`).
    pub fn parse(token: &str, yaw: f32, pitch: f32) -> Result<Self, String> {
        match token.to_ascii_lowercase().as_str() {
            "n" | "north" => Ok(Direction::North),
            "s" | "south" => Ok(Direction::South),
            "e" | "east" => Ok(Direction::East),
            "w" | "west" => Ok(Direction::West),
            "u" | "up" => Ok(Direction::Up),
            "d" | "down" => Ok(Direction::Down),
            "me" | "f" | "forward" => Ok(Direction::from_look(yaw, pitch)),
            "b" | "back" => Ok(Direction::from_look(yaw, pitch).opposite()),
            "l" | "left" => Ok(Direction::horizontal_from_yaw(yaw).rotate_left()),
            "r" | "right" => Ok(Direction::horizontal_from_yaw(yaw).rotate_right()),
            _ => Err(format!("Unknown direction '{token}' (use north/south/east/west/up/down).")),
        }
    }
}

/// `(min, max)` of two corners, in any order.
pub fn corners(a: Pos, b: Pos) -> (Pos, Pos) {
    (
        Pos { x: a.x.min(b.x), y: a.y.min(b.y), z: a.z.min(b.z) },
        Pos { x: a.x.max(b.x), y: a.y.max(b.y), z: a.z.max(b.z) },
    )
}

/// Block count of the inclusive box `min..=max`.
pub fn volume(min: Pos, max: Pos) -> u64 {
    // i64 extents, saturating u64 product (audit BMC-09a): corners spanning
    // the i32 range wrapped the extent negative and the volume down to a small
    // value, sliding under the selection cap; a saturated volume always reads
    // over any cap instead.
    [max.x as i64 - min.x as i64 + 1, max.y as i64 - min.y as i64 + 1, max.z as i64 - min.z as i64 + 1]
        .iter()
        .try_fold(1u64, |v, d| v.checked_mul(*d as u64))
        .unwrap_or(u64::MAX)
}

/// Parse explicit coordinates from either `["x,y,z"]` or `["x", "y", "z"]`.
pub fn parse_coords(args: &[String]) -> Result<Pos, String> {
    let parts: Vec<&str> = match args {
        [single] => single.split(',').collect(),
        [x, y, z] => vec![x.as_str(), y.as_str(), z.as_str()],
        _ => return Err("Expected coordinates as 'x,y,z' or 'x y z'.".into()),
    };
    if parts.len() != 3 {
        return Err("Expected coordinates as 'x,y,z' or 'x y z'.".into());
    }
    let parse_one = |s: &str| s.trim().parse::<i32>().map_err(|_| format!("Invalid coordinate '{s}'."));
    Ok(Pos { x: parse_one(parts[0])?, y: parse_one(parts[1])?, z: parse_one(parts[2])? })
}

/// Expand the normalized box `(min, max)` by `amount` in `dir` and `reverse` in `dir.opposite()`.
pub fn expand(min: Pos, max: Pos, dir: Direction, amount: i32, reverse: i32) -> Result<(Pos, Pos), String> {
    if amount < 0 || reverse < 0 {
        return Err("Expansion amount must be non-negative.".into());
    }
    let (mut min, mut max) = (min, max);
    match dir {
        Direction::East => {
            max.x = max.x.checked_add(amount).ok_or("Selection coordinate overflow.")?;
            min.x = min.x.checked_sub(reverse).ok_or("Selection coordinate overflow.")?;
        }
        Direction::West => {
            min.x = min.x.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
            max.x = max.x.checked_add(reverse).ok_or("Selection coordinate overflow.")?;
        }
        Direction::Up => {
            max.y = max.y.checked_add(amount).ok_or("Selection coordinate overflow.")?;
            min.y = min.y.checked_sub(reverse).ok_or("Selection coordinate overflow.")?;
        }
        Direction::Down => {
            min.y = min.y.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
            max.y = max.y.checked_add(reverse).ok_or("Selection coordinate overflow.")?;
        }
        Direction::South => {
            max.z = max.z.checked_add(amount).ok_or("Selection coordinate overflow.")?;
            min.z = min.z.checked_sub(reverse).ok_or("Selection coordinate overflow.")?;
        }
        Direction::North => {
            min.z = min.z.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
            max.z = max.z.checked_add(reverse).ok_or("Selection coordinate overflow.")?;
        }
    }
    Ok((min, max))
}

/// Contract the normalized box `(min, max)` by moving the face opposite `dir` toward `dir`
/// by `amount`, and the `dir` face inward by `reverse`. Clamps to a 1-block thickness rather
/// than inverting.
pub fn contract(min: Pos, max: Pos, dir: Direction, amount: i32, reverse: i32) -> Result<(Pos, Pos), String> {
    if amount < 0 || reverse < 0 {
        return Err("Contraction amount must be non-negative.".into());
    }
    let (mut min, mut max) = (min, max);
    match dir {
        Direction::East => {
            min.x = min.x.saturating_add(amount).min(max.x);
            max.x = max.x.saturating_sub(reverse).max(min.x);
        }
        Direction::West => {
            max.x = max.x.saturating_sub(amount).max(min.x);
            min.x = min.x.saturating_add(reverse).min(max.x);
        }
        Direction::Up => {
            min.y = min.y.saturating_add(amount).min(max.y);
            max.y = max.y.saturating_sub(reverse).max(min.y);
        }
        Direction::Down => {
            max.y = max.y.saturating_sub(amount).max(min.y);
            min.y = min.y.saturating_add(reverse).min(max.y);
        }
        Direction::South => {
            min.z = min.z.saturating_add(amount).min(max.z);
            max.z = max.z.saturating_sub(reverse).max(min.z);
        }
        Direction::North => {
            max.z = max.z.saturating_sub(amount).max(min.z);
            min.z = min.z.saturating_add(reverse).min(max.z);
        }
    }
    Ok((min, max))
}

/// Shift both corners of the selection by `amount` blocks in `dir`.
pub fn shift(min: Pos, max: Pos, dir: Direction, amount: i32) -> Result<(Pos, Pos), String> {
    let (ux, uy, uz) = dir.unit();
    let dx = ux.checked_mul(amount).ok_or("Selection coordinate overflow.")?;
    let dy = uy.checked_mul(amount).ok_or("Selection coordinate overflow.")?;
    let dz = uz.checked_mul(amount).ok_or("Selection coordinate overflow.")?;
    let add = |p: Pos| -> Result<Pos, String> {
        Ok(Pos {
            x: p.x.checked_add(dx).ok_or("Selection coordinate overflow.")?,
            y: p.y.checked_add(dy).ok_or("Selection coordinate overflow.")?,
            z: p.z.checked_add(dz).ok_or("Selection coordinate overflow.")?,
        })
    };
    Ok((add(min)?, add(max)?))
}

/// Expand the selection outward on horizontal and/or vertical axes by `amount`.
pub fn outset(min: Pos, max: Pos, amount: i32, horizontal: bool, vertical: bool) -> Result<(Pos, Pos), String> {
    if amount < 0 {
        return Err("Outset amount must be non-negative.".into());
    }
    let (mut min, mut max) = (min, max);
    if horizontal {
        min.x = min.x.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        max.x = max.x.checked_add(amount).ok_or("Selection coordinate overflow.")?;
        min.z = min.z.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        max.z = max.z.checked_add(amount).ok_or("Selection coordinate overflow.")?;
    }
    if vertical {
        min.y = min.y.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        max.y = max.y.checked_add(amount).ok_or("Selection coordinate overflow.")?;
    }
    Ok((min, max))
}

/// Shrink the selection inward on horizontal and/or vertical axes by `amount`.
pub fn inset(min: Pos, max: Pos, amount: i32, horizontal: bool, vertical: bool) -> Result<(Pos, Pos), String> {
    if amount < 0 {
        return Err("Inset amount must be non-negative.".into());
    }
    let (mut min, mut max) = (min, max);
    if horizontal {
        min.x = min.x.checked_add(amount).ok_or("Selection coordinate overflow.")?;
        max.x = max.x.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        min.z = min.z.checked_add(amount).ok_or("Selection coordinate overflow.")?;
        max.z = max.z.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        if min.x > max.x || min.z > max.z {
            return Err(format!("Selection is too small to inset by {amount}."));
        }
    }
    if vertical {
        min.y = min.y.checked_add(amount).ok_or("Selection coordinate overflow.")?;
        max.y = max.y.checked_sub(amount).ok_or("Selection coordinate overflow.")?;
        if min.y > max.y {
            return Err(format!("Selection is too small to inset by {amount}."));
        }
    }
    Ok((min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_from_look_and_relative() {
        assert_eq!(Direction::from_look(0.0, -60.0), Direction::Up);
        assert_eq!(Direction::from_look(0.0, 60.0), Direction::Down);
        assert_eq!(Direction::from_look(0.0, 0.0), Direction::South);
        assert_eq!(Direction::from_look(90.0, 0.0), Direction::West);
        assert_eq!(Direction::from_look(180.0, 0.0), Direction::North);
        assert_eq!(Direction::from_look(-90.0, 0.0), Direction::East);

        assert_eq!(Direction::parse("left", 0.0, 0.0).unwrap(), Direction::East);
        assert_eq!(Direction::parse("right", 0.0, 0.0).unwrap(), Direction::West);
        assert_eq!(Direction::parse("back", 0.0, 0.0).unwrap(), Direction::North);
        assert_eq!(Direction::parse("u", 0.0, 0.0).unwrap(), Direction::Up);
        assert!(Direction::parse("diagonal", 0.0, 0.0).is_err());
    }

    #[test]
    fn parse_coords_supports_comma_and_space_forms() {
        let a = parse_coords(&["10,64,-20".into()]).unwrap();
        assert_eq!(a, Pos { x: 10, y: 64, z: -20 });
        let b = parse_coords(&["10".into(), "64".into(), "-20".into()]).unwrap();
        assert_eq!(b, a);
        assert!(parse_coords(&["10,64".into()]).is_err());
        assert!(parse_coords(&["10".into(), "abc".into(), "0".into()]).is_err());
    }

    #[test]
    fn expand_contract_shift_outset_inset() {
        let min = Pos { x: 0, y: 10, z: 0 };
        let max = Pos { x: 5, y: 15, z: 5 };

        let (e_min, e_max) = expand(min, max, Direction::North, 3, 2).unwrap();
        assert_eq!((e_min, e_max), (Pos { x: 0, y: 10, z: -3 }, Pos { x: 5, y: 15, z: 7 }));

        let (c_min, c_max) = contract(min, max, Direction::Up, 2, 1).unwrap();
        assert_eq!((c_min, c_max), (Pos { x: 0, y: 12, z: 0 }, Pos { x: 5, y: 14, z: 5 }));

        // Over-contracting clamps to 1-block thickness rather than inverting.
        let (c_min2, c_max2) = contract(min, max, Direction::Up, 100, 0).unwrap();
        assert_eq!((c_min2, c_max2), (Pos { x: 0, y: 15, z: 0 }, Pos { x: 5, y: 15, z: 5 }));

        let (s_min, s_max) = shift(min, max, Direction::East, 10).unwrap();
        assert_eq!((s_min, s_max), (Pos { x: 10, y: 10, z: 0 }, Pos { x: 15, y: 15, z: 5 }));

        let (o_min, o_max) = outset(min, max, 2, true, false).unwrap();
        assert_eq!((o_min, o_max), (Pos { x: -2, y: 10, z: -2 }, Pos { x: 7, y: 15, z: 7 }));

        let (i_min, i_max) = inset(min, max, 2, true, true).unwrap();
        assert_eq!((i_min, i_max), (Pos { x: 2, y: 12, z: 2 }, Pos { x: 3, y: 13, z: 3 }));

        assert!(inset(min, max, 3, true, true).is_err());
        assert!(expand(Pos { x: 0, y: 0, z: 0 }, Pos { x: i32::MAX, y: 0, z: 0 }, Direction::East, 1, 0).is_err());
    }
}
