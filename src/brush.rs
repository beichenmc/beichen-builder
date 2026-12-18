//! Item-bound building brushes (`//brush`, `//br`).
//!
//! Each player can bind a `sphere` or `cyl` brush to the item type currently
//! held in their main hand (excluding air and the selection wand). Right-clicking
//! air or a block with a bound item paints the brush shape at the targeted block
//! via a paced `RegionOp::SetBlocks` job.

use crate::bindings::beichenmc::plugin::region_jobs::ClipboardVolume;
use crate::bindings::beichenmc::plugin::types::BlockPos;
use crate::geometry;
use crate::pattern::{self, Pattern};
use crate::region;
use crate::selection::Pos;

/// Maximum brush radius to keep interactive right-click jobs responsive.
pub const MAX_BRUSH_RADIUS: f64 = 32.0;

/// Maximum smooth brush radius (cube half-extent around targeted block).
pub const MAX_SMOOTH_BRUSH_RADIUS: i32 = 16;

/// Maximum brush cylinder height.
pub const MAX_BRUSH_HEIGHT: i32 = 64;

/// Default raycast range (in blocks) for brush clicks.
pub const BRUSH_RANGE: f64 = 128.0;

/// Maximum configurable raycast range (in blocks) for `//brush range`.
pub const MAX_BRUSH_RANGE: f64 = 256.0;

#[derive(Clone, Debug)]
pub enum BrushShape {
    Sphere { radius: f64, hollow: bool },
    Cylinder { radius: f64, height: i32, hollow: bool },
    Smooth { radius: i32, iterations: u32 },
    Gravity { radius: i32, from_max_y: bool },
    Clipboard { skip_air: bool, use_origin: bool },
}

#[derive(Clone, Debug)]
pub struct Brush {
    pub shape: BrushShape,
    pub pattern: Option<Pattern>,
    pub pattern_text: String,
    pub mask: Option<pattern::GuestMask>,
    pub mask_text: Option<String>,
    pub range: f64,
}

impl Brush {
    pub fn permission_node(&self) -> &'static str {
        match self.shape {
            BrushShape::Sphere { .. } => "worldedit.brush.sphere",
            BrushShape::Cylinder { .. } => "worldedit.brush.cylinder",
            BrushShape::Smooth { .. } => "worldedit.brush.smooth",
            BrushShape::Gravity { .. } => "worldedit.brush.gravity",
            BrushShape::Clipboard { .. } => "worldedit.brush.clipboard",
        }
    }

    pub fn describe(&self) -> String {
        let mut extras = String::new();
        if (self.range - BRUSH_RANGE).abs() > f64::EPSILON {
            extras.push_str(&format!(", range={}", self.range));
        }
        if let Some(m) = &self.mask_text {
            extras.push_str(&format!(", mask={m}"));
        }
        match self.shape {
            BrushShape::Sphere { radius, hollow } => {
                let kind = if hollow { "hollow sphere" } else { "sphere" };
                format!("{kind} brush (pattern={}, radius={radius}{extras})", self.pattern_text)
            }
            BrushShape::Cylinder { radius, height, hollow } => {
                let kind = if hollow { "hollow cylinder" } else { "cylinder" };
                format!("{kind} brush (pattern={}, radius={radius}, height={height}{extras})", self.pattern_text)
            }
            BrushShape::Smooth { radius, iterations } => {
                format!("smooth brush (radius={radius}, iterations={iterations}{extras})")
            }
            BrushShape::Gravity { radius, from_max_y } => {
                let h = if from_max_y { " -h" } else { "" };
                format!("gravity brush{h} (radius={radius}{extras})")
            }
            BrushShape::Clipboard { skip_air, use_origin } => {
                let mut flags = Vec::new();
                if skip_air {
                    flags.push("-a");
                }
                if use_origin {
                    flags.push("-o");
                }
                let flag_str = if flags.is_empty() {
                    String::new()
                } else {
                    format!(" {}", flags.join(" "))
                };
                format!("clipboard brush{flag_str}{extras}")
            }
        }
    }

    /// Update the radius of a bound brush (`//brush size <radius>`).
    pub fn set_size(&mut self, radius: f64) -> Result<(), String> {
        if !radius.is_finite() || radius < 0.0 {
            return Err(format!("Brush radius must be non-negative: {radius}."));
        }
        match &mut self.shape {
            BrushShape::Sphere { radius: r, .. } | BrushShape::Cylinder { radius: r, .. } => {
                if radius > MAX_BRUSH_RADIUS {
                    return Err(format!("Brush radius {radius} exceeds the maximum ({MAX_BRUSH_RADIUS})."));
                }
                *r = radius;
                Ok(())
            }
            BrushShape::Smooth { radius: r, .. } | BrushShape::Gravity { radius: r, .. } => {
                let rounded = radius.round() as i32;
                if rounded <= 0 || rounded > MAX_SMOOTH_BRUSH_RADIUS {
                    return Err(format!(
                        "Brush radius must be between 1 and {MAX_SMOOTH_BRUSH_RADIUS}."
                    ));
                }
                *r = rounded;
                Ok(())
            }
            BrushShape::Clipboard { .. } => {
                Err("Clipboard brush does not have a configurable size.".into())
            }
        }
    }

    /// Update the raycast range of a bound brush (`//brush range <distance>`).
    pub fn set_range(&mut self, range: f64) -> Result<(), String> {
        if !range.is_finite() || range < 1.0 || range > MAX_BRUSH_RANGE {
            return Err(format!("Brush range must be between 1 and {MAX_BRUSH_RANGE}."));
        }
        self.range = range;
        Ok(())
    }

    /// Update the pattern of a bound brush (`//brush material <pattern>`).
    pub fn set_material(&mut self, pat: Pattern, text: String) -> Result<(), String> {
        match self.shape {
            BrushShape::Sphere { .. } | BrushShape::Cylinder { .. } => {
                self.pattern = Some(pat);
                self.pattern_text = text;
                Ok(())
            }
            BrushShape::Smooth { .. } | BrushShape::Gravity { .. } | BrushShape::Clipboard { .. } => {
                Err("This brush type does not use a material pattern.".into())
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
            BrushShape::Smooth { .. } | BrushShape::Gravity { .. } | BrushShape::Clipboard { .. } => Ok(Vec::new()),
        }
    }

    /// Generate the `(BlockPos, BlockState)` list for painting this brush at `center`.
    pub fn generate(
        &self,
        center: Pos,
        cap: u64,
        seed: u64,
        clipboard: Option<&ClipboardVolume>,
    ) -> Result<Vec<(BlockPos, String)>, String> {
        let positions = self.positions(center, cap)?;
        self.apply_pattern(positions, center, seed, clipboard)
    }

    /// Assign this brush's pattern across `positions` (used after optional mask filtering).
    pub fn apply_pattern(
        &self,
        positions: Vec<Pos>,
        origin: Pos,
        seed: u64,
        clipboard: Option<&ClipboardVolume>,
    ) -> Result<Vec<(BlockPos, String)>, String> {
        match self.pattern.as_ref() {
            Some(Pattern::Weighted(ws)) => Ok(geometry::assign_pattern(positions, ws, seed)),
            Some(Pattern::Clipboard) => {
                let clip = clipboard.ok_or("Nothing copied yet (use //copy).")?;
                geometry::assign_clipboard(positions, clip, origin)
            }
            None => Ok(Vec::new()),
        }
    }
}

/// Compute the `PasteOp::at` coordinate for a clipboard brush click at `center`.
///
/// With `use_origin`, pastes at `center` so the clipboard's own offset applies.
/// Otherwise centers the clipboard bounding box around `center` so `at + offset`
/// lands at `center - (width/2, height/2, length/2)`.
pub fn clipboard_paste_at(center: Pos, clip: &ClipboardVolume, use_origin: bool) -> Pos {
    if use_origin {
        center
    } else {
        let base_x = center.x.saturating_sub(clip.width / 2);
        let base_y = center.y.saturating_sub(clip.height / 2);
        let base_z = center.z.saturating_sub(clip.length / 2);
        Pos {
            x: base_x.saturating_sub(clip.offset.x),
            y: base_y.saturating_sub(clip.offset.y),
            z: base_z.saturating_sub(clip.offset.z),
        }
    }
}

/// Expand a clipboard brush stamp into `(Pos, BlockState)` pairs (used when a
/// brush mask is active so each destination cell can be checked against the mask).
pub fn clipboard_blocks(
    center: Pos,
    clip: &ClipboardVolume,
    use_origin: bool,
    skip_air: bool,
    cap: u64,
) -> Result<Vec<(Pos, String)>, String> {
    if clip.width <= 0 || clip.height <= 0 || clip.length <= 0 {
        return Err("Clipboard is empty.".into());
    }
    let w = clip.width as usize;
    let h = clip.height as usize;
    let l = clip.length as usize;
    let total = (w as u64)
        .checked_mul(h as u64)
        .and_then(|v| v.checked_mul(l as u64))
        .unwrap_or(u64::MAX);
    if total > cap {
        return Err(format!("Clipboard too large for masked brush: {total} blocks (max {cap})."));
    }
    if clip.cells.len() != total as usize {
        return Err("Clipboard cell buffer does not match its dimensions.".into());
    }
    let base = if use_origin {
        Pos {
            x: center.x.saturating_add(clip.offset.x),
            y: center.y.saturating_add(clip.offset.y),
            z: center.z.saturating_add(clip.offset.z),
        }
    } else {
        Pos {
            x: center.x.saturating_sub(clip.width / 2),
            y: center.y.saturating_sub(clip.height / 2),
            z: center.z.saturating_sub(clip.length / 2),
        }
    };
    let mut out = Vec::with_capacity(total as usize);
    for cy in 0..h {
        for cz in 0..l {
            for cx in 0..w {
                let pal_idx = usize::from(clip.cells[cx + cz * w + cy * w * l]);
                let state = clip
                    .palette
                    .get(pal_idx)
                    .ok_or("Clipboard cell references out-of-range palette entry.")?;
                if skip_air && region::is_air(state) {
                    continue;
                }
                out.push((
                    Pos {
                        x: base.x.saturating_add(cx as i32),
                        y: base.y.saturating_add(cy as i32),
                        z: base.z.saturating_add(cz as i32),
                    },
                    state.clone(),
                ));
            }
        }
    }
    Ok(out)
}

pub enum BrushCommand {
    Bind(Brush),
    Unbind,
    Info,
    Mask(Option<(pattern::GuestMask, String)>),
    Size(f64),
    Material(Pattern, String),
    Range(f64),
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

/// Parse `//brush <sphere|cyl|smooth|gravity|clipboard|size|material|range|mask|none|info> ...` arguments.
pub fn parse_args(args: &[String]) -> Result<BrushCommand, String> {
    let usage = "Usage: //brush <sphere|cyl|smooth|gravity|clipboard|size|material|range|mask|none|info> ...";
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        Some("none" | "unbind" | "clear") => Ok(BrushCommand::Unbind),
        Some("info") => Ok(BrushCommand::Info),
        Some("mask") => match args.get(1) {
            None => Ok(BrushCommand::Mask(None)),
            Some(m) => Ok(BrushCommand::Mask(Some((pattern::parse_guest_mask(m)?, m.clone())))),
        },
        Some("size") => {
            let r_str = args.get(1).ok_or("Usage: //brush size <radius>")?;
            Ok(BrushCommand::Size(parse_radius(r_str)?))
        }
        Some("range") => {
            let d_str = args.get(1).ok_or("Usage: //brush range <distance>")?;
            let dist: f64 = d_str.parse().map_err(|_| format!("Invalid brush range '{d_str}'."))?;
            if !dist.is_finite() || dist < 1.0 || dist > MAX_BRUSH_RANGE {
                return Err(format!("Brush range must be between 1 and {MAX_BRUSH_RANGE}."));
            }
            Ok(BrushCommand::Range(dist))
        }
        Some("material" | "mat") => {
            let pat_str = args.get(1).ok_or("Usage: //brush material <pattern>")?;
            let pat = pattern::parse_pattern(pat_str)?;
            Ok(BrushCommand::Material(pat, pat_str.clone()))
        }
        Some("gravity" | "grav") => {
            let mut from_max_y = false;
            let mut radius_str: Option<&str> = None;
            for arg in &args[1..] {
                match arg.as_str() {
                    "-h" => from_max_y = true,
                    other if radius_str.is_none() => radius_str = Some(other),
                    other => {
                        return Err(format!(
                            "Unknown gravity brush argument '{other}'. Usage: //brush gravity [radius] [-h]"
                        ))
                    }
                }
            }
            let radius: i32 = match radius_str {
                Some(r) => r.parse().map_err(|_| format!("Invalid gravity brush radius '{r}'."))?,
                None => 5,
            };
            if radius <= 0 || radius > MAX_SMOOTH_BRUSH_RADIUS {
                return Err(format!(
                    "Gravity brush radius must be between 1 and {MAX_SMOOTH_BRUSH_RADIUS}."
                ));
            }
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Gravity { radius, from_max_y },
                pattern: None,
                pattern_text: String::new(),
                mask: None,
                mask_text: None,
                range: BRUSH_RANGE,
            }))
        }
        Some("clipboard" | "copy") => {
            let mut skip_air = false;
            let mut use_origin = false;
            for flag in &args[1..] {
                match flag.as_str() {
                    "-a" => skip_air = true,
                    "-o" => use_origin = true,
                    other => return Err(format!("Unknown clipboard brush flag '{other}'. Usage: //brush clipboard [-a] [-o]")),
                }
            }
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Clipboard { skip_air, use_origin },
                pattern: None,
                pattern_text: String::new(),
                mask: None,
                mask_text: None,
                range: BRUSH_RANGE,
            }))
        }
        Some("smooth" | "sm") => {
            let radius: i32 = match args.get(1) {
                Some(r) => r.parse().map_err(|_| format!("Invalid smooth brush radius '{r}'."))?,
                None => 2,
            };
            if radius <= 0 || radius > MAX_SMOOTH_BRUSH_RADIUS {
                return Err(format!(
                    "Smooth brush radius must be between 1 and {MAX_SMOOTH_BRUSH_RADIUS}."
                ));
            }
            let iterations: u32 = match args.get(2) {
                Some(i) => i.parse().map_err(|_| format!("Invalid smooth iterations '{i}'."))?,
                None => 1,
            };
            if iterations == 0 || iterations > region::MAX_SMOOTH_ITERATIONS {
                return Err(format!(
                    "Smooth iterations must be between 1 and {}.",
                    region::MAX_SMOOTH_ITERATIONS
                ));
            }
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Smooth { radius, iterations },
                pattern: None,
                pattern_text: String::new(),
                mask: None,
                mask_text: None,
                range: BRUSH_RANGE,
            }))
        }
        Some("sphere" | "s") => {
            let mut rest = &args[1..];
            let mut hollow = false;
            if rest.first().is_some_and(|a| a == "-h") {
                hollow = true;
                rest = &rest[1..];
            }
            let pat_str = rest.first().ok_or("Usage: //brush sphere [-h] <pattern> [radius]")?;
            let pat = pattern::parse_pattern(pat_str)?;
            let radius = match rest.get(1) {
                Some(r) => parse_radius(r)?,
                None => 2.0,
            };
            Ok(BrushCommand::Bind(Brush {
                shape: BrushShape::Sphere { radius, hollow },
                pattern: Some(pat),
                pattern_text: pat_str.clone(),
                mask: None,
                mask_text: None,
                range: BRUSH_RANGE,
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
            let pat = pattern::parse_pattern(pat_str)?;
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
                pattern: Some(pat),
                pattern_text: pat_str.clone(),
                mask: None,
                mask_text: None,
                range: BRUSH_RANGE,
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
                assert!(matches!(b.pattern, Some(Pattern::Weighted(ref ws)) if ws.len() == 2));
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
        assert!(parse_args(&s(&["smooth", "0"])).is_err());
        assert!(parse_args(&s(&["smooth", "99"])).is_err());
        assert!(parse_args(&s(&["smooth", "3", "0"])).is_err());
        assert!(parse_args(&s(&["smooth", "3", "99"])).is_err());
    }

    #[test]
    fn parse_smooth_brush() {
        let BrushCommand::Bind(b) = parse_args(&s(&["smooth", "4", "2"])).unwrap() else {
            panic!("expected Bind");
        };
        assert!(matches!(b.shape, BrushShape::Smooth { radius: 4, iterations: 2 }));
        assert_eq!(b.permission_node(), "worldedit.brush.smooth");
        assert!(b.describe().contains("smooth brush (radius=4, iterations=2)"));

        let BrushCommand::Bind(def) = parse_args(&s(&["smooth"])).unwrap() else {
            panic!("expected Bind");
        };
        assert!(matches!(def.shape, BrushShape::Smooth { radius: 2, iterations: 1 }));
    }

    #[test]
    fn brush_generate_emits_bounded_blocks() {
        let BrushCommand::Bind(mut b) = parse_args(&s(&["sphere", "stone", "2"])).unwrap() else {
            panic!("expected Bind");
        };
        let blocks = b.generate(Pos { x: 0, y: 64, z: 0 }, 10_000, 123, None).unwrap();
        assert!(!blocks.is_empty());
        assert!(blocks.iter().all(|(_, state)| state == "stone"));

        b.mask = Some(pattern::parse_guest_mask("!air").unwrap());
        b.mask_text = Some("!air".into());
        assert!(b.describe().contains("mask=!air"));
    }

    #[test]
    fn parse_and_modify_clipboard_size_and_material_brushes() {
        let BrushCommand::Bind(mut b) = parse_args(&s(&["sphere", "stone", "2"])).unwrap() else {
            panic!("expected Bind");
        };
        b.set_size(6.0).unwrap();
        assert!(matches!(b.shape, BrushShape::Sphere { radius, .. } if radius == 6.0));
        b.set_material(Pattern::Clipboard, "#clipboard".into()).unwrap();
        assert_eq!(b.pattern_text, "#clipboard");
        assert!(matches!(b.pattern, Some(Pattern::Clipboard)));
        assert!(b.set_size(99.0).is_err());

        let BrushCommand::Bind(mut clip_b) = parse_args(&s(&["clipboard", "-a", "-o"])).unwrap() else {
            panic!("expected Bind");
        };
        assert!(matches!(clip_b.shape, BrushShape::Clipboard { skip_air: true, use_origin: true }));
        assert_eq!(clip_b.permission_node(), "worldedit.brush.clipboard");
        assert!(clip_b.describe().contains("clipboard brush -a -o"));
        assert!(clip_b.set_size(3.0).is_err());
        assert!(clip_b.set_material(Pattern::Clipboard, "#clipboard".into()).is_err());

        assert!(matches!(parse_args(&s(&["size", "5"])).unwrap(), BrushCommand::Size(r) if r == 5.0));
        assert!(matches!(parse_args(&s(&["mat", "#clipboard"])).unwrap(), BrushCommand::Material(Pattern::Clipboard, _)));
        assert!(parse_args(&s(&["clipboard", "-x"])).is_err());
    }

    #[test]
    fn clipboard_brush_paste_offset_and_skip_air() {
        let clip = ClipboardVolume {
            width: 2,
            height: 2,
            length: 2,
            offset: BlockPos { x: 1, y: -1, z: 2 },
            palette: vec!["minecraft:air".into(), "minecraft:stone".into()],
            cells: vec![0, 1, 0, 0, 1, 0, 0, 0],
            block_entities: Vec::new(),
        };
        let center = Pos { x: 10, y: 64, z: 20 };
        assert_eq!(clipboard_paste_at(center, &clip, true), center);
        // Centered: base = (9, 63, 19), so at = base - offset = (8, 64, 17).
        assert_eq!(clipboard_paste_at(center, &clip, false), Pos { x: 8, y: 64, z: 17 });

        let solid_only = clipboard_blocks(center, &clip, false, true, 100).unwrap();
        assert_eq!(solid_only.len(), 2);
        assert!(solid_only.iter().all(|(_, s)| s == "minecraft:stone"));

        let all_cells = clipboard_blocks(center, &clip, false, false, 100).unwrap();
        assert_eq!(all_cells.len(), 8);
    }

    #[test]
    fn parse_gravity_and_range_brushes() {
        let BrushCommand::Bind(mut g) = parse_args(&s(&["gravity", "6", "-h"])).unwrap() else {
            panic!("expected Bind");
        };
        assert!(matches!(g.shape, BrushShape::Gravity { radius: 6, from_max_y: true }));
        assert_eq!(g.permission_node(), "worldedit.brush.gravity");
        assert!(g.describe().contains("gravity brush -h (radius=6)"));
        g.set_size(4.0).unwrap();
        assert!(matches!(g.shape, BrushShape::Gravity { radius: 4, from_max_y: true }));
        g.set_range(64.0).unwrap();
        assert_eq!(g.range, 64.0);
        assert!(g.describe().contains("range=64"));
        assert!(g.set_range(0.0).is_err());
        assert!(g.set_range(MAX_BRUSH_RANGE + 1.0).is_err());

        let BrushCommand::Bind(def) = parse_args(&s(&["grav"])).unwrap() else {
            panic!("expected Bind");
        };
        assert!(matches!(def.shape, BrushShape::Gravity { radius: 5, from_max_y: false }));

        assert!(matches!(parse_args(&s(&["range", "48"])).unwrap(), BrushCommand::Range(r) if r == 48.0));
        assert!(parse_args(&s(&["range", "0"])).is_err());
        assert!(parse_args(&s(&["range", "999"])).is_err());
        assert!(parse_args(&s(&["gravity", "0"])).is_err());
        assert!(parse_args(&s(&["gravity", "-x"])).is_err());
    }
}
