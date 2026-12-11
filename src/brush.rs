//! Item-bound building brushes (`//brush`, `//br`).
//!
//! Each player can bind a `sphere` or `cyl` brush to the item type currently
//! held in their main hand (excluding air and the selection wand). Right-clicking
//! air or a block with a bound item paints the brush shape at the targeted block
//! via a paced `RegionOp::SetBlocks` job.

use crate::bindings::beichenmc::plugin::region_jobs::WeightedState;
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::geometry;
use crate::pattern;
use crate::selection::Pos;

/// Maximum brush radius to keep interactive right-click jobs responsive.
pub const MAX_BRUSH_RADIUS: f64 = 32.0;

/// Maximum brush cylinder height.
pub const MAX_BRUSH_HEIGHT: i32 = 64;

/// Maximum raycast range (in blocks) for brush clicks.
pub const BRUSH_RANGE: f64 = 128.0;

#[derive(Clone, Debug)]
pub enum BrushShape {
    Sphere { radius: f64, hollow: bool },
    Cylinder { radius: f64, height: i32, hollow: bool },
}

#[derive(Clone, Debug)]
pub struct Brush {
    pub shape: BrushShape,
    pub pattern: Vec<WeightedState>,
    pub pattern_text: String,
    pub mask: Option<pattern::GuestMask>,
    pub mask_text: Option<String>,
}

impl Brush {
    pub fn permission_node(&self) -> &'static str {
        match self.shape {
            BrushShape::Sphere { .. } => "worldedit.brush.sphere",
            BrushShape::Cylinder { .. } => "worldedit.brush.cylinder",
        }
    }

    pub fn describe(&self) -> String {
        let mask_suffix = match &self.mask_text {
            Some(m) => format!(", mask={m}"),
            None => String::new(),
        };
        match self.shape {
            BrushShape::Sphere { radius, hollow } => {
                let kind = if hollow { "hollow sphere" } else { "sphere" };
                format!("{kind} brush (pattern={}, radius={radius}{mask_suffix})", self.pattern_text)
            }
            BrushShape::Cylinder { radius, height, hollow } => {
                let kind = if hollow { "hollow cylinder" } else { "cylinder" };
                format!("{kind} brush (pattern={}, radius={radius}, height={height}{mask_suffix})", self.pattern_text)
            }
        }
    }

    /// Generate the candidate block positions for painting this brush at `center`.
    pub fn positions(&self, center: Pos, cap: u64) -> Result<Vec<Pos>, String> {
        match self.shape {
            BrushShape::Sphere { radius, hollow } => {
                geometry::sphere(center, radius, radius, radius, hollow, cap)
            }
            BrushShape::Cylinder { radius, height, hollow } => {
                geometry::cylinder(center, radius, radius, height, hollow, cap)
            }
        }
    }

    /// Generate the `(BlockPos, BlockState)` list for painting this brush at `center`.
    pub fn generate(&self, center: Pos, cap: u64, seed: u64) -> Result<Vec<(BlockPos, String)>, String> {
        let positions = self.positions(center, cap)?;
        Ok(geometry::assign_pattern(positions, &self.pattern, seed))
    }
}

pub enum BrushCommand {
    Bind(Brush),
    Unbind,
    Info,
    Mask(Option<(pattern::GuestMask, String)>),
}

fn parse_radius(s: &str) -> Result<f64, String> {
    let r: f64 = s.parse().map_err(|_| format!("Invalid brush radius '{s}'."))?;
    if !r.is_finite() || r < 0.0 {
        return Err(format!("Brush radius must be non-negative: '{s}'."));
    }
    if r > MAX_BRUSH_RADIUS {
        return Err(format!("Brush radius {r} exceeds the maximum ({MAX_BRUSH_RADIUS})."));
    }
    Ok(r)
}

/// Parse `//brush <sphere|cyl|mask|none|info> ...` arguments.
pub fn parse_args(args: &[String]) -> Result<BrushCommand, String> {
    let usage = "Usage: //brush <sphere|cyl|mask|none|info> [-h] <pattern> [radius] [height]";
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        Some("none" | "unbind" | "clear") => Ok(BrushCommand::Unbind),
        Some("info") => Ok(BrushCommand::Info),
        Some("mask") => match args.get(1) {
            None => Ok(BrushCommand::Mask(None)),
            Some(m) => Ok(BrushCommand::Mask(Some((pattern::parse_guest_mask(m)?, m.clone())))),
        },
        Some("sphere" | "s") => {
            let mut rest = &args[1..];
            let mut hollow = false;
            if rest.first().is_some_and(|a| a == "-h") {
                hollow = true;
                rest = &rest[1..];
            }
            let pat_str = rest.first().ok_or("Usage: //brush sphere [-h] <pattern> [radius]")?;
            let pat = pattern::parse(pat_str)?;
            let radius = match rest.get(1) {
                Some(r) => parse_radius(r)?,
                None => 2.0,
            };
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Sphere { radius, hollow },
                pattern: pat,
                pattern_text: pat_str.clone(),
                mask: None,
                mask_text: None,
            }))
        }
        Some("cyl" | "cylinder" | "c") => {
            let mut rest = &args[1..];
            let mut hollow = false;
            if rest.first().is_some_and(|a| a == "-h") {
                hollow = true;
                rest = &rest[1..];
            }
            let pat_str = rest.first().ok_or("Usage: //brush cyl [-h] <pattern> [radius] [height]")?;
            let pat = pattern::parse(pat_str)?;
            let radius = match rest.get(1) {
                Some(r) => parse_radius(r)?,
                None => 2.0,
            };
            let height: i32 = match rest.get(2) {
                Some(h) => h.parse().map_err(|_| format!("Invalid brush height '{h}'."))?,
                None => 1,
            };
            if height == 0 {
                return Err("Brush height must be non-zero.".into());
            }
            if height.unsigned_abs() > MAX_BRUSH_HEIGHT as u32 {
                return Err(format!("Brush height exceeds the maximum ({MAX_BRUSH_HEIGHT})."));
            }
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Cylinder { radius, height, hollow },
                pattern: pat,
                pattern_text: pat_str.clone(),
                mask: None,
                mask_text: None,
            }))
        }
        _ => Err(usage.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn parse_sphere_and_cyl_brushes() {
        let cmd = parse_args(&s(&["sphere", "stone", "4"])).unwrap();
        match cmd {
            BrushCommand::Bind(b) => {
                assert!(matches!(b.shape, BrushShape::Sphere { radius, hollow: false } if radius == 4.0));
                assert_eq!(b.permission_node(), "worldedit.brush.sphere");
                assert!(b.describe().contains("sphere brush"));
            }
            _ => panic!("expected Bind"),
        }

        let cmd = parse_args(&s(&["sphere", "-h", "50%stone,50%cobblestone"])).unwrap();
        match cmd {
            BrushCommand::Bind(b) => {
                assert!(matches!(b.shape, BrushShape::Sphere { radius, hollow: true } if radius == 2.0));
                assert_eq!(b.pattern.len(), 2);
            }
            _ => panic!("expected Bind"),
        }

        let cmd = parse_args(&s(&["cyl", "-h", "glass", "3", "5"])).unwrap();
        match cmd {
            BrushCommand::Bind(b) => {
                assert!(matches!(
                    b.shape,
                    BrushShape::Cylinder { radius, height: 5, hollow: true } if radius == 3.0
                ));
                assert_eq!(b.permission_node(), "worldedit.brush.cylinder");
            }
            _ => panic!("expected Bind"),
        }

        assert!(matches!(parse_args(&s(&["none"])).unwrap(), BrushCommand::Unbind));
        assert!(matches!(parse_args(&s(&["info"])).unwrap(), BrushCommand::Info));
        assert!(matches!(parse_args(&s(&["mask"])).unwrap(), BrushCommand::Mask(None)));
        match parse_args(&s(&["mask", "!air"])).unwrap() {
            BrushCommand::Mask(Some((mask, text))) => {
                assert!(mask.negated);
                assert_eq!(mask.entries, vec!["air"]);
                assert_eq!(text, "!air");
            }
            _ => panic!("expected Mask(Some)"),
        }
    }

    #[test]
    fn parse_rejects_invalid_brush_args() {
        assert!(parse_args(&s(&[])).is_err());
        assert!(parse_args(&s(&["sphere"])).is_err());
        assert!(parse_args(&s(&["sphere", "stone", "99"])).is_err());
        assert!(parse_args(&s(&["sphere", "stone", "-1"])).is_err());
        assert!(parse_args(&s(&["cyl", "stone", "3", "0"])).is_err());
        assert!(parse_args(&s(&["cyl", "stone", "3", "200"])).is_err());
    }

    #[test]
    fn brush_generate_emits_bounded_blocks() {
        let BrushCommand::Bind(mut b) = parse_args(&s(&["sphere", "stone", "2"])).unwrap() else {
            panic!("expected Bind");
        };
        let blocks = b.generate(Pos { x: 0, y: 64, z: 0 }, 10_000, 123).unwrap();
        assert!(!blocks.is_empty());
        assert!(blocks.iter().all(|(_, state)| state == "stone"));

        b.mask = Some(pattern::parse_guest_mask("!air").unwrap());
        b.mask_text = Some("!air".into());
        assert!(b.describe().contains("mask=!air"));
    }
}
