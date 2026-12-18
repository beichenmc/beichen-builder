//! builder — Paced region-editing commands as a guest: the selection wand
//! (`//wand`, left click position 1, right click position 2), `//pos1`, `//pos2`,
//! `//sel`, `//size`, `//set`, `//replace`, `//copy`, `//cut`, `//paste [-a]`,
//! `//rotate`, `//undo`, `//redo` and `//schem save|load|list`.
//!
//! The host's `region-jobs` queue paces every write, and it keeps each player's
//! clipboard and undo history. This guest keeps the selections, parses the
//! pattern/mask syntax, reads the schematic files and formats the messages (a job's
//! outcome arrives as `region-job-finished`).
//!
//! Permissions: each command's `worldedit.*` node reads as an explicit permission
//! verdict first, then the operator level (`>= 2`).
//! Config: `plugins/builder/config.yml` (`wand_item`, `max_blocks`).

mod bindings;
mod brush;
mod clipboard;
mod fmt;
mod geometry;
mod pattern;
mod region;
mod schem;
mod selection;
mod util;

use std::collections::BTreeMap;

use parking_lot::Mutex;
use serde::Deserialize;

use bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use bindings::beichenmc::plugin::events::{
    self, Event, EventKind, Hand, InteractAction, PlayerInteractEvent, RegionJobFinishedEvent,
};
use bindings::beichenmc::plugin::region_jobs::{
    self, ClipboardVolume, CopyOp, FillOp, JobKind, PasteOp, RegionOp, ReplaceOp,
};
use bindings::beichenmc::plugin::types::{ChatTarget, Priority};
use bindings::beichenmc::plugin::{inventory, log, player, server, storage, world};
use bindings::Guest;
use selection::{corners, volume, Direction, Pos};

const CONFIG_FILE: &str = "config.yml";

const NODE_WAND: &str = "worldedit.wand";
const NODE_SELECT: &str = "worldedit.selection.pos";
const NODE_HPOS: &str = "worldedit.selection.hpos";
const NODE_SIZE: &str = "worldedit.selection.size";
const NODE_EXPAND: &str = "worldedit.selection.expand";
const NODE_CONTRACT: &str = "worldedit.selection.contract";
const NODE_SHIFT: &str = "worldedit.selection.shift";
const NODE_OUTSET: &str = "worldedit.selection.outset";
const NODE_INSET: &str = "worldedit.selection.inset";
const NODE_REGION_SET: &str = "worldedit.region.set";
const NODE_REGION_REPLACE: &str = "worldedit.region.replace";
const NODE_REGION_WALLS: &str = "worldedit.region.walls";
const NODE_REGION_FACES: &str = "worldedit.region.faces";
const NODE_REGION_CENTER: &str = "worldedit.region.center";
const NODE_REGION_OVERLAY: &str = "worldedit.region.overlay";
const NODE_REGION_NATURALIZE: &str = "worldedit.region.naturalize";
const NODE_REGION_HOLLOW: &str = "worldedit.region.hollow";
const NODE_REGION_SMOOTH: &str = "worldedit.region.smooth";
const NODE_REGION_LINE: &str = "worldedit.region.line";
const NODE_DRAIN: &str = "worldedit.drain";
const NODE_FIXWATER: &str = "worldedit.fixwater";
const NODE_FIXLAVA: &str = "worldedit.fixlava";
const NODE_THAW: &str = "worldedit.thaw";
const NODE_SNOW: &str = "worldedit.snow";
const NODE_GREEN: &str = "worldedit.green";
const NODE_FLORA: &str = "worldedit.flora";
const NODE_EXTINGUISH: &str = "worldedit.extinguish";
const NODE_REMOVENEAR: &str = "worldedit.removenear";
const NODE_REPLACENEAR: &str = "worldedit.replacenear";
const NODE_REMOVEABOVE: &str = "worldedit.removeabove";
const NODE_REMOVEBELOW: &str = "worldedit.removebelow";
const NODE_GEN_SPHERE: &str = "worldedit.generation.sphere";
const NODE_GEN_CYLINDER: &str = "worldedit.generation.cylinder";
const NODE_GEN_CONE: &str = "worldedit.generation.cone";
const NODE_GEN_PYRAMID: &str = "worldedit.generation.pyramid";
const NODE_FILL: &str = "worldedit.fill";
const NODE_FILLR: &str = "worldedit.fill.recursive";
const NODE_CLIP_COPY: &str = "worldedit.clipboard.copy";
const NODE_CLIP_CUT: &str = "worldedit.clipboard.cut";
const NODE_CLIP_PASTE: &str = "worldedit.clipboard.paste";
const NODE_CLIP_ROTATE: &str = "worldedit.clipboard.rotate";
const NODE_CLIP_FLIP: &str = "worldedit.clipboard.flip";
const NODE_COUNT: &str = "worldedit.analysis.count";
const NODE_DISTR: &str = "worldedit.analysis.distr";
const NODE_STACK: &str = "worldedit.region.stack";
const NODE_MOVE: &str = "worldedit.region.move";
const NODE_BRUSH_MASK: &str = "worldedit.brush.options.mask";
const NODE_BRUSH_SIZE: &str = "worldedit.brush.options.size";
const NODE_BRUSH_MATERIAL: &str = "worldedit.brush.options.material";
const NODE_BRUSH_RANGE: &str = "worldedit.brush.options.range";
const NODES_BRUSH: &[&str] = &[
    "worldedit.brush.sphere",
    "worldedit.brush.cylinder",
    "worldedit.brush.smooth",
    "worldedit.brush.gravity",
    "worldedit.brush.clipboard",
    NODE_BRUSH_MASK,
    NODE_BRUSH_SIZE,
    NODE_BRUSH_MATERIAL,
    NODE_BRUSH_RANGE,
];
const NODES_UNDO: &[&str] = &["worldedit.history.undo", "worldedit.history.undo.self"];
const NODES_REDO: &[&str] = &["worldedit.history.redo", "worldedit.history.redo.self"];
const NODES_SCHEM_SAVE: &[&str] = &["worldedit.schematic.save", "worldedit.clipboard.save"];
const NODES_SCHEM_LOAD: &[&str] = &["worldedit.schematic.load", "worldedit.clipboard.load"];
const NODE_SCHEM_LIST: &str = "worldedit.schematic.list";
const NODE_SCHEM_DELETE: &str = "worldedit.schematic.delete";
const NODE_CANCEL: &str = "worldedit.cancel";

/// The roots builder answers to: `//set` is the root `/set` (the client strips one slash). `/rotate`
/// is vanilla's, so the clipboard rotate is `//rotate`.
const COMMANDS: [&str; 62] = [
    "/wand", "/pos1", "/pos2", "/hpos1", "/hpos2", "/sel", "/size", "/expand", "/contract", "/shift", "/outset",
    "/inset", "/set", "/replace", "/walls", "/faces", "/outline", "/center", "/overlay", "/naturalize", "/hollow",
    "/smooth", "/line", "/sphere", "/hsphere", "/cyl", "/hcyl", "/cone", "/hcone", "/pyramid", "/hpyramid", "/count",
    "/distr", "/stack", "/move", "/drain", "/fixwater", "/fixlava", "/thaw", "/snow", "/green", "/flora", "/fill",
    "/fillr", "/extinguish", "/ex", "/removenear", "/replacenear", "/removeabove", "/removebelow", "/copy", "/cut",
    "/paste", "/rotate", "/flip", "/brush", "/br", "/mask", "/undo", "/redo", "/cancel", "/schem",
];

const DENIED: &str = "You don't have permission to do this.";
const NO_PLAYER: &str = "Only players can use builder commands.";
const NEED_SELECTION: &str = "Set both positions first (wand, //pos1 and //pos2).";
const NOTHING_COPIED: &str = "Nothing copied yet (use //copy).";

/// Selection wand item and per-selection block cap (`plugins/builder/config.yml`).
#[derive(Deserialize, Clone)]
#[serde(default)]
struct Config {
    /// Item that acts as the selection wand (`minecraft:wooden_axe`, or the bare name).
    wand_item: String,
    /// Most blocks one selection may cover (`worldedit.max_blocks`).
    max_blocks: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self { wand_item: "minecraft:wooden_axe".into(), max_blocks: 4_000_000 }
    }
}

/// One player's selection positions, in one world.
#[derive(Default)]
struct Selection {
    world: Option<String>,
    pos1: Option<Pos>,
    pos2: Option<Pos>,
}

struct State {
    config: Config,
    /// Pre-normalized wand item identifier (`minecraft:...`), avoids cloning `Config` on every click.
    wand_id: String,
    /// Selections by player uuid.
    selections: BTreeMap<String, Selection>,
    /// Active (queued or running) region job ids by owner uuid.
    active_jobs: BTreeMap<String, Vec<u64>>,
    /// Bound brushes by player uuid -> item registry name.
    brushes: BTreeMap<String, BTreeMap<String, brush::Brush>>,
}

/// Never held across a host call: a host call can re-enter the guest (a job
/// finishes, an event fires), and this mutex is not reentrant.
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock();
    let state = guard.get_or_insert_with(|| {
        let config = Config::default();
        let wand_id = wand_name(&config.wand_item);
        State {
            config,
            wand_id,
            selections: BTreeMap::new(),
            active_jobs: BTreeMap::new(),
            brushes: BTreeMap::new(),
        }
    });
    f(state)
}

fn config() -> Config {
    with_state(|s| s.config.clone())
}

/// `minecraft:` is implied for a bare item name.
fn wand_name(configured: &str) -> String {
    if configured.contains(':') { configured.to_string() } else { format!("minecraft:{configured}") }
}

/// `worldedit.*` for `uuid`: an explicit verdict wins, else the operator level
/// (`>= 2`), which is what applies when no permissions plugin is active.
fn allowed(uuid: &str, node: &str) -> bool {
    match player::explicit_permission(uuid, node) {
        Some(verdict) => verdict,
        None => player::op_level(uuid) >= 2,
    }
}

fn require(uuid: &str, node: &str) -> Result<(), String> {
    if allowed(uuid, node) { Ok(()) } else { Err(DENIED.into()) }
}

fn require_any(uuid: &str, nodes: &[&str]) -> Result<(), String> {
    if nodes.iter().any(|node| allowed(uuid, node)) { Ok(()) } else { Err(DENIED.into()) }
}

/// The calling player's uuid. Console and RCON cannot use builder commands.
fn caller(sender: &CommandSender) -> Result<String, String> {
    match (&sender.kind, &sender.player) {
        (SenderKind::Player, Some(uuid)) => Ok(uuid.clone()),
        _ => Err(NO_PLAYER.into()),
    }
}

/// A chat line to one player, or to the console (a console line inside a command
/// call becomes the command's output). The host takes JSON text components.
fn reply(to: Option<&str>, text: &str) {
    let target = match to {
        Some(uuid) => ChatTarget::Player(uuid.to_string()),
        None => ChatTarget::Console,
    };
    server::send_chat(&target, &fmt::to_json(text));
}

/// Send an error or `Usage: ...` reply styled in red (or yellow/light_purple/white for usage).
fn reply_err(to: Option<&str>, message: &str) {
    let target = match to {
        Some(uuid) => ChatTarget::Player(uuid.to_string()),
        None => ChatTarget::Console,
    };
    server::send_chat(&target, &fmt::error_to_json(message));
}

/// The player's feet block, world, yaw, and pitch.
fn here_full(uuid: &str) -> Result<(Pos, String, f32, f32), String> {
    let loc = player::position(uuid).ok_or("Player not found.")?;
    let pos = Pos {
        x: loc.pos.x.floor() as i32,
        y: loc.pos.y.floor() as i32,
        z: loc.pos.z.floor() as i32,
    };
    Ok((pos, loc.world, loc.yaw, loc.pitch))
}

/// The player's feet block and world (`player.position`, `player.world-of`).
fn here(uuid: &str) -> Result<(Pos, String), String> {
    let (pos, world, _, _) = here_full(uuid)?;
    Ok((pos, world))
}

/// Record one selection point. A point in another world starts a new selection.
/// Returns the chat line for the player.
fn set_point(uuid: &str, world: &str, first: bool, pos: Pos) -> String {
    let (count, which) = with_state(|s| {
        let sel = s.selections.entry(uuid.to_string()).or_default();
        if sel.world.as_deref() != Some(world) {
            sel.pos1 = None;
            sel.pos2 = None;
            sel.world = Some(world.to_string());
        }
        if first {
            sel.pos1 = Some(pos);
        } else {
            sel.pos2 = Some(pos);
        }
        let count = match (sel.pos1, sel.pos2) {
            (Some(a), Some(b)) => {
                let (min, max) = corners(a, b);
                format!(" <gray>(</gray><white>{}</white> <gray>block(s) selected)</gray>", volume(min, max))
            }
            _ => String::new(),
        };
        (count, if first { "First" } else { "Second" })
    });
    format!("{which} position set to <gray>(</gray><white>{}</white><gray>, </gray><white>{}</white><gray>, </gray><white>{}</white><gray>)</gray>{count}<light_purple>.</light_purple>", pos.x, pos.y, pos.z)
}

/// The player's raw `(pos1, pos2)` selection endpoints in their current world.
fn raw_selection_points(uuid: &str) -> Result<(String, Pos, Pos), String> {
    let (_, world) = here(uuid)?;
    let points = with_state(|s| {
        s.selections.get(uuid).and_then(|sel| match (sel.pos1, sel.pos2, &sel.world) {
            (Some(a), Some(b), Some(w)) => Some((w.clone(), a, b)),
            _ => None,
        })
    });
    let (sel_world, a, b) = points.ok_or(NEED_SELECTION)?;
    if sel_world != world {
        return Err("Your selection is in another world.".into());
    }
    Ok((world, a, b))
}

/// The player's selection in their current world, without enforcing `max_blocks`.
fn raw_selection(uuid: &str) -> Result<(String, Pos, Pos), String> {
    let (world, a, b) = raw_selection_points(uuid)?;
    let (min, max) = corners(a, b);
    Ok((world, min, max))
}

/// The player's selection in their current world, clamped by the cap. The
/// build-height clamp is the host's (its refusal names the box).
fn selection(uuid: &str) -> Result<(String, Pos, Pos), String> {
    let (world, min, max) = raw_selection(uuid)?;
    let n = volume(min, max);
    let cap = config().max_blocks;
    if n > cap {
        return Err(format!("Too many blocks in selection: {n} (max {cap})."));
    }
    Ok((world, min, max))
}

/// Replace both corners of the player's selection in `world`.
fn update_selection(uuid: &str, world: &str, min: Pos, max: Pos) {
    with_state(|s| {
        let sel = s.selections.entry(uuid.to_string()).or_default();
        sel.world = Some(world.to_string());
        sel.pos1 = Some(min);
        sel.pos2 = Some(max);
    });
}

fn submit(uuid: &str, world: &str, op: RegionOp) -> Result<(), String> {
    let job_id = region_jobs::submit(uuid, world, &op)?;
    with_state(|s| s.active_jobs.entry(uuid.to_string()).or_default().push(job_id));
    Ok(())
}

fn forget_job(owner: &str, job_id: u64) {
    with_state(|s| {
        if let Some(jobs) = s.active_jobs.get_mut(owner) {
            jobs.retain(|&id| id != job_id);
            if jobs.is_empty() {
                s.active_jobs.remove(owner);
            }
        }
    });
}

fn cmd_wand(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_WAND)?;
    let item = wand_name(&config().wand_item);
    player::give_item(uuid, &item, 1).map_err(|e| format!("Cannot give the wand: {e}"))?;
    reply(Some(uuid), "Wand given. <gray>Left click:</gray> <white>position 1</white><gray>. Right click:</gray> <white>position 2</white><gray>.</gray>");
    Ok(())
}

fn cmd_pos(uuid: &str, first: bool, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_SELECT)?;
    let (feet, world) = here(uuid)?;
    let pos = if args.is_empty() { feet } else { selection::parse_coords(args)? };
    reply(Some(uuid), &set_point(uuid, &world, first, pos));
    Ok(())
}

fn cmd_hpos(uuid: &str, first: bool) -> Result<(), String> {
    require(uuid, NODE_HPOS)?;
    let (_, world) = here(uuid)?;
    let target = player::get_target_block_exact(uuid, 128.0).ok_or("No block in sight.")?;
    let pos = Pos { x: target.x, y: target.y, z: target.z };
    reply(Some(uuid), &set_point(uuid, &world, first, pos));
    Ok(())
}

fn parse_amount_reverse_dir(
    args: &[String],
    yaw: f32,
    pitch: f32,
    usage: &str,
) -> Result<(i32, i32, Direction), String> {
    let amount: i32 = args
        .first()
        .ok_or_else(|| usage.to_string())?
        .parse()
        .map_err(|_| usage.to_string())?;
    let (reverse, dir) = match args.len() {
        1 => (0, Direction::from_look(yaw, pitch)),
        2 => match args[1].parse::<i32>() {
            Ok(rev) => (rev, Direction::from_look(yaw, pitch)),
            Err(_) => (0, Direction::parse(&args[1], yaw, pitch)?),
        },
        _ => {
            let rev: i32 = args[1].parse().map_err(|_| usage.to_string())?;
            let dir = Direction::parse(&args[2], yaw, pitch)?;
            (rev, dir)
        }
    };
    Ok((amount, reverse, dir))
}

fn cmd_expand(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_EXPAND)?;
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let (world, min, max) = raw_selection(uuid)?;
    if args.first().is_some_and(|a| a.eq_ignore_ascii_case("vert")) {
        let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
        let top_y = max_y_excl.saturating_sub(1);
        let new_min = Pos { x: min.x, y: min_y, z: min.z };
        let new_max = Pos { x: max.x, y: top_y, z: max.z };
        update_selection(uuid, &world, new_min, new_max);
        reply(
            Some(uuid),
            &format!("Region expanded vertically to <white>y={min_y}..={top_y}</white> <gray>(</gray><white>{}</white> <gray>block(s) selected).</gray>", volume(new_min, new_max)),
        );
        return Ok(());
    }
    let (amount, reverse, dir) =
        parse_amount_reverse_dir(args, yaw, pitch, "Usage: //expand <amount|vert> [reverse] [direction]")?;
    let (new_min, new_max) = selection::expand(min, max, dir, amount, reverse)?;
    update_selection(uuid, &world, new_min, new_max);
    reply(
        Some(uuid),
        &format!("Region expanded <white>{}</white> <gray>(</gray><white>{}</white> <gray>block(s) selected).</gray>", dir.name(), volume(new_min, new_max)),
    );
    Ok(())
}

fn cmd_contract(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_CONTRACT)?;
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let (world, min, max) = raw_selection(uuid)?;
    let (amount, reverse, dir) =
        parse_amount_reverse_dir(args, yaw, pitch, "Usage: //contract <amount> [reverse] [direction]")?;
    let (new_min, new_max) = selection::contract(min, max, dir, amount, reverse)?;
    update_selection(uuid, &world, new_min, new_max);
    reply(
        Some(uuid),
        &format!("Region contracted <white>{}</white> <gray>(</gray><white>{}</white> <gray>block(s) selected).</gray>", dir.name(), volume(new_min, new_max)),
    );
    Ok(())
}

fn cmd_shift(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_SHIFT)?;
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let (world, min, max) = raw_selection(uuid)?;
    let usage = "Usage: //shift <amount> [direction]";
    let amount: i32 = args.first().ok_or(usage)?.parse().map_err(|_| usage)?;
    let dir = match args.get(1) {
        Some(token) => Direction::parse(token, yaw, pitch)?,
        None => Direction::from_look(yaw, pitch),
    };
    let (new_min, new_max) = selection::shift(min, max, dir, amount)?;
    update_selection(uuid, &world, new_min, new_max);
    reply(Some(uuid), &format!("Region shifted <white>{amount}</white> <gray>block(s)</gray> <white>{}</white><light_purple>.</light_purple>", dir.name()));
    Ok(())
}

fn cmd_outset_inset(uuid: &str, args: &[String], grow: bool) -> Result<(), String> {
    require(uuid, if grow { NODE_OUTSET } else { NODE_INSET })?;
    let usage = if grow { "Usage: //outset [-h|-v] <amount>" } else { "Usage: //inset [-h|-v] <amount>" };
    let mut horiz = false;
    let mut vert = false;
    let mut amount_str: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "-h" => horiz = true,
            "-v" => vert = true,
            other if amount_str.is_none() => amount_str = Some(other),
            _ => return Err(usage.into()),
        }
    }
    if !horiz && !vert {
        horiz = true;
        vert = true;
    }
    let amount: i32 = amount_str.ok_or(usage)?.parse().map_err(|_| usage)?;
    let (world, min, max) = raw_selection(uuid)?;
    let (new_min, new_max) = if grow {
        selection::outset(min, max, amount, horiz, vert)?
    } else {
        selection::inset(min, max, amount, horiz, vert)?
    };
    update_selection(uuid, &world, new_min, new_max);
    let verb = if grow { "outset" } else { "inset" };
    reply(Some(uuid), &format!("Region {verb} by <white>{amount}</white> <gray>(</gray><white>{}</white> <gray>block(s) selected).</gray>", volume(new_min, new_max)));
    Ok(())
}

fn cmd_sel(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_SELECT)?;
    with_state(|s| s.selections.remove(uuid));
    reply(Some(uuid), "Selection cleared.");
    Ok(())
}

fn cmd_size(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_SIZE)?;
    let (a, b) = with_state(|s| {
        let sel = s.selections.get(uuid)?;
        Some((sel.pos1?, sel.pos2?))
    })
    .ok_or(NEED_SELECTION)?;
    let (min, max) = corners(a, b);
    let (w, h, l) = (
        max.x as i64 - min.x as i64 + 1,
        max.y as i64 - min.y as i64 + 1,
        max.z as i64 - min.z as i64 + 1,
    );
    reply(Some(uuid), &format!("Selection: <white>{w}x{h}x{l}</white> <gray>(</gray><white>{}</white> <gray>block(s)).</gray>", volume(min, max)));
    Ok(())
}

fn apply_pattern(
    uuid: &str,
    positions: Vec<Pos>,
    pat: &pattern::Pattern,
    origin: Pos,
    seed: u64,
) -> Result<Vec<(bindings::beichenmc::plugin::types::BlockPos, String)>, String> {
    match pat {
        pattern::Pattern::Weighted(ws) => Ok(geometry::assign_pattern(positions, ws, seed)),
        pattern::Pattern::Clipboard => {
            let clip = region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?;
            geometry::assign_clipboard(positions, &clip, origin)
        }
    }
}

fn cmd_set(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_SET)?;
    let pat = pattern::parse_pattern(args.first().ok_or("Usage: //set <pattern>")?)?;
    match pat {
        pattern::Pattern::Weighted(pattern) => {
            let (world, min, max) = selection(uuid)?;
            let n = volume(min, max);
            submit(uuid, &world, RegionOp::Fill(FillOp { min: min.wit(), max: max.wit(), pattern }))?;
            reply(Some(uuid), &format!("<gray>Setting</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
            Ok(())
        }
        pattern::Pattern::Clipboard => {
            let (world, min, max) = raw_selection(uuid)?;
            let cap = geometry::effective_cap(config().max_blocks);
            let positions = region::box_positions(min, max, cap)?;
            let n = positions.len();
            let blocks = apply_pattern(uuid, positions, &pat, min, shape_seed(min, 0x5345_5420))?;
            submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
            reply(Some(uuid), &format!("<gray>Setting</gray> <light_purple>{n}</light_purple> <gray>block(s) from clipboard...</gray>"));
            Ok(())
        }
    }
}

fn cmd_replace(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_REPLACE)?;
    match args {
        [pat_str] => {
            let pat = pattern::parse_pattern(pat_str)?;
            let mask = pattern::parse_guest_mask("!air,cave_air,void_air")?;
            let (world, min, _, positions, states) = read_selection_states(uuid)?;
            let matched = region::filter_positions_by_mask(positions, &states, &mask);
            if matched.is_empty() {
                reply(Some(uuid), "<yellow>No non-air blocks in selection to replace.</yellow>");
                return Ok(());
            }
            let n = matched.len();
            let blocks = apply_pattern(uuid, matched, &pat, min, shape_seed(min, 0x5245_504c))?;
            submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
            reply(Some(uuid), &format!("<gray>Replacing</gray> <light_purple>{n}</light_purple> <gray>non-air block(s)...</gray>"));
            Ok(())
        }
        [mask_str, pat_str] => {
            let pat = pattern::parse_pattern(pat_str)?;
            if mask_str.starts_with('!') || matches!(pat, pattern::Pattern::Clipboard) {
                let mask = pattern::parse_guest_mask(mask_str)?;
                let (world, min, _, positions, states) = read_selection_states(uuid)?;
                let matched = region::filter_positions_by_mask(positions, &states, &mask);
                if matched.is_empty() {
                    reply(Some(uuid), "<yellow>No blocks matched the mask.</yellow>");
                    return Ok(());
                }
                let n = matched.len();
                let blocks = apply_pattern(uuid, matched, &pat, min, shape_seed(min, 0x5245_504c))?;
                submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
                reply(Some(uuid), &format!("<gray>Replacing</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
                Ok(())
            } else {
                let mask = pattern::parse_mask(mask_str)?;
                let pattern::Pattern::Weighted(pattern) = pat else { unreachable!() };
                let (world, min, max) = selection(uuid)?;
                submit(uuid, &world, RegionOp::Replace(ReplaceOp { min: min.wit(), max: max.wit(), mask, pattern }))?;
                reply(Some(uuid), "<gray>Replacing blocks...</gray>");
                Ok(())
            }
        }
        _ => Err("Usage: //replace [mask] <pattern>".into()),
    }
}

fn shape_seed(origin: Pos, salt: u64) -> u64 {
    ((origin.x as u64) << 42) ^ ((origin.y as u64) << 21) ^ (origin.z as u64) ^ salt
}

fn cmd_walls(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_WALLS)?;
    let pat = pattern::parse_pattern(args.first().ok_or("Usage: //walls <pattern>")?)?;
    let (world, min, max) = raw_selection(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::walls(min, max, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, min, shape_seed(min, 0x5741_4c4c))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Setting</gray> <light_purple>{n}</light_purple> <gray>wall block(s)...</gray>"));
    Ok(())
}

fn cmd_faces(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_FACES)?;
    let pat = pattern::parse_pattern(args.first().ok_or("Usage: //faces <pattern>")?)?;
    let (world, min, max) = raw_selection(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::faces(min, max, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, min, shape_seed(min, 0x4641_4345))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Setting</gray> <light_purple>{n}</light_purple> <gray>face block(s)...</gray>"));
    Ok(())
}

fn cmd_center(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_CENTER)?;
    let pat = pattern::parse_pattern(args.first().ok_or("Usage: //center <pattern>")?)?;
    let (world, min, max) = raw_selection(uuid)?;
    let positions = geometry::center(min, max);
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, min, shape_seed(min, 0x4345_4e54))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Setting</gray> <light_purple>{n}</light_purple> <gray>center block(s)...</gray>"));
    Ok(())
}

fn cmd_sphere(uuid: &str, args: &[String], hollow: bool) -> Result<(), String> {
    require(uuid, NODE_GEN_SPHERE)?;
    let usage = if hollow { "Usage: //hsphere <pattern> <radius>" } else { "Usage: //sphere <pattern> <radius>" };
    let (Some(pat_str), Some(rad_str)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let pat = pattern::parse_pattern(pat_str)?;
    let (rx, ry, rz) = geometry::parse_sphere_radii(rad_str)?;
    let (center, world) = here(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::sphere(center, rx, ry, rz, hollow, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, center, shape_seed(center, 0x5350_4852))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Generating sphere (</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>"));
    Ok(())
}

fn cmd_cyl(uuid: &str, args: &[String], hollow: bool) -> Result<(), String> {
    require(uuid, NODE_GEN_CYLINDER)?;
    let usage =
        if hollow { "Usage: //hcyl <pattern> <radius> [height]" } else { "Usage: //cyl <pattern> <radius> [height]" };
    let (Some(pat_str), Some(rad_str)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let pat = pattern::parse_pattern(pat_str)?;
    let (rx, rz) = geometry::parse_cyl_radii(rad_str)?;
    let height: i32 = match args.get(2) {
        Some(h) => h.parse().map_err(|_| format!("Invalid height '{h}'."))?,
        None => 1,
    };
    let (center, world) = here(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::cylinder(center, rx, rz, height, hollow, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, center, shape_seed(center, 0x4359_4c49))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Generating cylinder (</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>"));
    Ok(())
}

fn cmd_cone(uuid: &str, args: &[String], hollow: bool) -> Result<(), String> {
    require(uuid, NODE_GEN_CONE)?;
    let usage =
        if hollow { "Usage: //hcone <pattern> <radius> [height]" } else { "Usage: //cone <pattern> <radius> [height]" };
    let (Some(pat_str), Some(rad_str)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let pat = pattern::parse_pattern(pat_str)?;
    let (rx, rz) = geometry::parse_cyl_radii(rad_str)?;
    let height: i32 = match args.get(2) {
        Some(h) => h.parse().map_err(|_| format!("Invalid height '{h}'."))?,
        None => rx.max(rz).ceil().max(1.0) as i32,
    };
    let (center, world) = here(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::cone(center, rx, rz, height, hollow, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, center, shape_seed(center, 0x434f_4e45))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Generating cone (</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>"));
    Ok(())
}

fn cmd_pyramid(uuid: &str, args: &[String], hollow: bool) -> Result<(), String> {
    require(uuid, NODE_GEN_PYRAMID)?;
    let usage =
        if hollow { "Usage: //hpyramid <pattern> <size>" } else { "Usage: //pyramid <pattern> <size>" };
    let (Some(pat_str), Some(size_str)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let pat = pattern::parse_pattern(pat_str)?;
    let size: i32 = size_str.parse().map_err(|_| format!("Invalid pyramid size '{size_str}'."))?;
    let (center, world) = here(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::pyramid(center, size, hollow, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, center, shape_seed(center, 0x5059_5241))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Generating pyramid (</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>"));
    Ok(())
}

fn read_selection_states(uuid: &str) -> Result<(String, Pos, Pos, Vec<Pos>, Vec<String>), String> {
    let (world, min, max) = raw_selection(uuid)?;
    let read_cap = region::effective_read_cap(config().max_blocks);
    let positions = region::box_positions(min, max, read_cap)?;
    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
    let states = world::get_blocks(&world, &wit_positions);
    region::validate_read_states(&states, positions.len())?;
    Ok((world, min, max, positions, states))
}

fn cmd_count(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_COUNT)?;
    let mask_str = args.first().ok_or("Usage: //count <mask>")?;
    let mask = pattern::parse_guest_mask(mask_str)?;
    let (_, _, _, _, states) = read_selection_states(uuid)?;
    let matched = region::count_matching(&states, &mask);
    reply(Some(uuid), &format!("Counted <white>{matched}</white> <gray>matching block(s) out of</gray> <white>{}</white><light_purple>.</light_purple>", states.len()));
    Ok(())
}

fn cmd_distr(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_DISTR)?;
    let separate_states = args.iter().any(|a| a == "-d");
    let (_, _, _, _, states) = read_selection_states(uuid)?;
    let entries = region::distribution(&states, separate_states);
    for line in region::format_distribution(&entries, states.len() as u64, 15) {
        reply(Some(uuid), &format!("<gray>{line}</gray>"));
    }
    Ok(())
}

fn cmd_stack(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_STACK)?;
    let usage = "Usage: //stack <count> [direction] [-a] [-s]";
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let mut skip_air = false;
    let mut shift_sel = false;
    let mut positional: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-a" => skip_air = true,
            "-s" => shift_sel = true,
            other => positional.push(other),
        }
    }
    let count: i32 = positional.first().ok_or(usage)?.parse().map_err(|_| usage)?;
    let dir = match positional.get(1) {
        Some(tok) => Direction::parse(tok, yaw, pitch)?,
        None => Direction::from_look(yaw, pitch),
    };
    let (world, min, max, positions, states) = read_selection_states(uuid)?;
    let write_cap = geometry::effective_cap(config().max_blocks);
    let (changes, (last_min, last_max)) =
        region::build_stack(min, max, &positions, &states, dir, count, skip_air, write_cap)?;
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    if shift_sel {
        update_selection(uuid, &world, last_min, last_max);
    }
    reply(Some(uuid), &format!("<gray>Stacking</gray> <white>{count}</white> <gray>time(s)</gray> <white>{}</white> <gray>(</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>", dir.name()));
    Ok(())
}

fn cmd_move(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_MOVE)?;
    let usage = "Usage: //move <count> [direction] [leave-pattern] [-a] [-s]";
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let mut skip_air = false;
    let mut shift_sel = false;
    let mut positional: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-a" => skip_air = true,
            "-s" => shift_sel = true,
            other => positional.push(other),
        }
    }
    let count: i32 = positional.first().ok_or(usage)?.parse().map_err(|_| usage)?;
    let (dir, leave_str) = match positional.get(1) {
        Some(tok) => match Direction::parse(tok, yaw, pitch) {
            Ok(d) => (d, positional.get(2).copied()),
            Err(_) if positional.len() == 2 => (Direction::from_look(yaw, pitch), Some(*tok)),
            Err(e) => return Err(e),
        },
        None => (Direction::from_look(yaw, pitch), None),
    };
    let leave_pattern = match leave_str {
        Some(pat) => pattern::parse_pattern(pat)?,
        None => pattern::parse_pattern("minecraft:air")?,
    };
    let clip = if matches!(leave_pattern, pattern::Pattern::Clipboard) {
        Some(region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?)
    } else {
        None
    };
    let (world, min, max, positions, states) = read_selection_states(uuid)?;
    let write_cap = geometry::effective_cap(config().max_blocks);
    let (changes, (dest_min, dest_max)) = region::build_move(
        min,
        max,
        &positions,
        &states,
        dir,
        count,
        skip_air,
        &leave_pattern,
        clip.as_ref(),
        shape_seed(min, 0x4d4f_5645),
        write_cap,
    )?;
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    if shift_sel {
        update_selection(uuid, &world, dest_min, dest_max);
    }
    reply(Some(uuid), &format!("<gray>Moving</gray> <white>{count}</white> <gray>block(s)</gray> <white>{}</white> <gray>(</gray><light_purple>{n}</light_purple> <gray>block(s) queued)...</gray>", dir.name()));
    Ok(())
}

fn cmd_overlay(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_OVERLAY)?;
    let pat = pattern::parse_pattern(args.first().ok_or("Usage: //overlay <pattern>")?)?;
    let clip = if matches!(pat, pattern::Pattern::Clipboard) {
        Some(region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?)
    } else {
        None
    };
    let (world, min, max, _, states) = read_selection_states(uuid)?;
    let changes = region::build_overlay(min, max, &states, &pat, clip.as_ref(), shape_seed(min, 0x4f56_4552))?;
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No exposed surface blocks inside the selection to overlay.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Overlaying</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
    Ok(())
}

fn cmd_naturalize(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_REGION_NATURALIZE)?;
    let (world, min, max, _, states) = read_selection_states(uuid)?;
    let changes = region::build_naturalize(min, max, &states);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No naturalizable blocks needed changes.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Naturalizing</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
    Ok(())
}

fn cmd_hollow(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_HOLLOW)?;
    let usage = "Usage: //hollow [thickness] [pattern]";
    let (thickness, pat_str) = match args.len() {
        0 => (1u32, None),
        1 => match args[0].parse::<u32>() {
            Ok(t) => (t, None),
            Err(_) => (1u32, Some(args[0].as_str())),
        },
        _ => {
            let t: u32 = args[0].parse().map_err(|_| usage.to_string())?;
            (t, Some(args[1].as_str()))
        }
    };
    let fill_pattern = match pat_str {
        Some(p) => pattern::parse_pattern(p)?,
        None => pattern::parse_pattern("minecraft:air")?,
    };
    let clip = if matches!(fill_pattern, pattern::Pattern::Clipboard) {
        Some(region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?)
    } else {
        None
    };
    let (world, min, max, _, states) = read_selection_states(uuid)?;
    let changes = region::build_hollow(
        min,
        max,
        &states,
        thickness,
        &fill_pattern,
        clip.as_ref(),
        shape_seed(min, 0x484f_4c4c),
    )?;
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No interior blocks to hollow out.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Hollowing</gray> <light_purple>{n}</light_purple> <gray>interior block(s)...</gray>"));
    Ok(())
}

fn scan_around_player(
    uuid: &str,
    radius: i32,
) -> Result<(String, Vec<Pos>, Vec<(i32, i32)>, i32, i32, Vec<String>), String> {
    let (center, world) = here(uuid)?;
    let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
    let read_cap = region::effective_read_cap(config().max_blocks);
    let (positions, columns, y_lo, y_hi) = util::column_grid(center, radius, min_y, max_y_excl, read_cap)?;
    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
    let states = world::get_blocks(&world, &wit_positions);
    region::validate_read_states(&states, positions.len())?;
    Ok((world, positions, columns, y_lo, y_hi, states))
}

fn cmd_fill(uuid: &str, args: &[String], recursive: bool) -> Result<(), String> {
    require(uuid, if recursive { NODE_FILLR } else { NODE_FILL })?;
    let usage = if recursive {
        "Usage: //fillr <pattern> <radius> [depth]"
    } else {
        "Usage: //fill <pattern> <radius> [depth]"
    };
    let (Some(pat_str), Some(rad_str)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let pat = pattern::parse_pattern(pat_str)?;
    let radius = util::parse_radius(rad_str)?;
    let depth: i32 = match args.get(2) {
        Some(d) => util::parse_radius(d)?,
        None => {
            if recursive {
                radius
            } else {
                1
            }
        }
    };
    let (center, world) = here(uuid)?;
    let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
    let read_cap = region::effective_read_cap(config().max_blocks);
    let y_lo = center.y.saturating_sub(depth - 1);
    let y_hi = center.y;
    let (positions, columns, y_lo, y_hi) =
        util::column_grid_range(center, radius, y_lo, y_hi, min_y, max_y_excl, read_cap)?;
    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
    let states = world::get_blocks(&world, &wit_positions);
    region::validate_read_states(&states, positions.len())?;
    let targets = util::fill_cavity(center, &columns, y_lo, y_hi, &states, recursive);
    if targets.is_empty() {
        reply(Some(uuid), "<yellow>No air cavity found at your position to fill.</yellow>");
        return Ok(());
    }
    let n = targets.len();
    let changes = apply_pattern(uuid, targets, &pat, center, shape_seed(center, 0x4649_4c4c))?;
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Filling</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
    Ok(())
}

fn cmd_drain(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_DRAIN)?;
    let usage = "Usage: //drain <radius> [-w]";
    let mut include_waterlogged = false;
    let mut radius_str: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "-w" => include_waterlogged = true,
            other if radius_str.is_none() => radius_str = Some(other),
            _ => return Err(usage.into()),
        }
    }
    let radius = util::parse_radius(radius_str.ok_or(usage)?)?;
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_drain(&positions, &states, include_waterlogged);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No fluids found to drain.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Draining</gray> <light_purple>{n}</light_purple> <gray>fluid block(s)...</gray>"));
    Ok(())
}

fn cmd_fix_fluid(uuid: &str, args: &[String], fluid: &str, node: &str, label: &str) -> Result<(), String> {
    require(uuid, node)?;
    let usage = format!("Usage: //fix{label} <radius>");
    let radius = util::parse_radius(args.first().map(String::as_str).ok_or(usage)?)?;
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_fix_fluid(&positions, &states, fluid);
    if changes.is_empty() {
        reply(Some(uuid), &format!("<yellow>No flowing {label} found to fix.</yellow>"));
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Fixing</gray> <light_purple>{n}</light_purple> <gray>flowing {label} block(s)...</gray>"));
    Ok(())
}

fn cmd_thaw(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_THAW)?;
    let radius = util::parse_radius(args.first().map(String::as_str).ok_or("Usage: //thaw <radius>")?)?;
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_thaw(&positions, &states);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No snow or ice found to thaw.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Thawing</gray> <light_purple>{n}</light_purple> <gray>block(s)...</gray>"));
    Ok(())
}

fn cmd_snow(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_SNOW)?;
    let radius = util::parse_radius(args.first().map(String::as_str).ok_or("Usage: //snow <radius>")?)?;
    let (world, _, columns, y_lo, y_hi, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_snow(&columns, y_lo, y_hi, &states);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No surfaces found to cover with snow.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Covering</gray> <light_purple>{n}</light_purple> <gray>block(s) with snow/ice...</gray>"));
    Ok(())
}

fn cmd_smooth(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_SMOOTH)?;
    let (iterations, mask) = match args {
        [] => (1u32, None),
        [first] => match first.parse::<u32>() {
            Ok(it) => (it, None),
            Err(_) => (1u32, Some(pattern::parse_guest_mask(first)?)),
        },
        [first, second, ..] => {
            let it: u32 = first.parse().map_err(|_| format!("Invalid iteration count '{first}'."))?;
            let m = pattern::parse_guest_mask(second)?;
            (it, Some(m))
        }
    };
    let (world, min, max, _, states) = read_selection_states(uuid)?;
    let changes = region::build_smooth(min, max, &states, iterations, mask.as_ref())?;
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>Selection is already smooth.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Smoothing terrain (</gray><light_purple>{n}</light_purple> <gray>block(s),</gray> <white>{iterations}</white> <gray>pass(es))...</gray>"));
    Ok(())
}

fn cmd_line(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REGION_LINE)?;
    let usage = "Usage: //line <pattern> [thickness]";
    let pat_str = args.first().ok_or(usage)?;
    let pat = pattern::parse_pattern(pat_str)?;
    let thickness: i32 = match args.get(1) {
        Some(t) => t.parse().map_err(|_| format!("Invalid line thickness '{t}'."))?,
        None => 0,
    };
    let (world, pos1, pos2) = raw_selection_points(uuid)?;
    let cap = geometry::effective_cap(config().max_blocks);
    let positions = geometry::line(pos1, pos2, thickness, cap)?;
    let n = positions.len();
    let blocks = apply_pattern(uuid, positions, &pat, pos1, shape_seed(pos1, 0x4c49_4e45))?;
    submit(uuid, &world, RegionOp::SetBlocks(blocks))?;
    reply(Some(uuid), &format!("<gray>Drawing line (</gray><light_purple>{n}</light_purple> <gray>block(s))...</gray>"));
    Ok(())
}

fn cmd_green(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_GREEN)?;
    let usage = "Usage: //green <radius> [-f]";
    let mut include_coarse = false;
    let mut radius_str: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "-f" => include_coarse = true,
            other if radius_str.is_none() => radius_str = Some(other),
            _ => return Err(usage.into()),
        }
    }
    let radius = util::parse_radius(radius_str.ok_or(usage)?)?;
    let (world, _, columns, y_lo, y_hi, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_green(&columns, y_lo, y_hi, &states, include_coarse);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No exposed dirt found to grass.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Greening</gray> <light_purple>{n}</light_purple> <gray>dirt block(s)...</gray>"));
    Ok(())
}

fn cmd_flora(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_FLORA)?;
    let radius = match args.first() {
        Some(r) => util::parse_radius(r)?,
        None => 10,
    };
    let (center, _) = here(uuid)?;
    let (world, _, columns, y_lo, y_hi, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_flora(&columns, y_lo, y_hi, &states, shape_seed(center, 0x464c_4f52));
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No suitable grass or sand surfaces found for flora.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Placing</gray> <light_purple>{n}</light_purple> <gray>flora block(s)...</gray>"));
    Ok(())
}

fn cmd_extinguish(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_EXTINGUISH)?;
    let radius = match args.first() {
        Some(r) => util::parse_radius(r)?,
        None => 40,
    };
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_extinguish(&positions, &states);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No fire found to extinguish.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Extinguishing</gray> <light_purple>{n}</light_purple> <gray>fire block(s)...</gray>"));
    Ok(())
}

fn cmd_removenear(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REMOVENEAR)?;
    let usage = "Usage: //removenear <mask> [radius]";
    let mask_str = args.first().ok_or(usage)?;
    let mask = pattern::parse_guest_mask(mask_str)?;
    let radius = match args.get(1) {
        Some(r) => util::parse_radius(r)?,
        None => 10,
    };
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let changes = util::build_removenear(&positions, &states, &mask);
    if changes.is_empty() {
        reply(Some(uuid), "<yellow>No matching blocks found nearby.</yellow>");
        return Ok(());
    }
    let n = changes.len();
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Removing</gray> <light_purple>{n}</light_purple> <gray>matching block(s)...</gray>"));
    Ok(())
}

fn cmd_replacenear(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_REPLACENEAR)?;
    let usage = "Usage: //replacenear <radius> <mask> <pattern>";
    let (Some(rad_str), Some(mask_str), Some(pat_str)) = (args.first(), args.get(1), args.get(2)) else {
        return Err(usage.into());
    };
    let radius = util::parse_radius(rad_str)?;
    let mask = pattern::parse_guest_mask(mask_str)?;
    let pat = pattern::parse_pattern(pat_str)?;
    let (center, _) = here(uuid)?;
    let (world, positions, _, _, _, states) = scan_around_player(uuid, radius)?;
    let matched = region::filter_positions_by_mask(positions, &states, &mask);
    if matched.is_empty() {
        reply(Some(uuid), "<yellow>No matching blocks found nearby.</yellow>");
        return Ok(());
    }
    let n = matched.len();
    let changes = apply_pattern(uuid, matched, &pat, center, shape_seed(center, 0x524e_4541))?;
    submit(uuid, &world, RegionOp::SetBlocks(changes))?;
    reply(Some(uuid), &format!("<gray>Replacing</gray> <light_purple>{n}</light_purple> <gray>matching block(s) nearby...</gray>"));
    Ok(())
}

fn cmd_remove_vertical(uuid: &str, args: &[String], above: bool) -> Result<(), String> {
    require(uuid, if above { NODE_REMOVEABOVE } else { NODE_REMOVEBELOW })?;
    let size: i32 = match args.first() {
        Some(s) => s.parse().map_err(|_| format!("Invalid size '{s}'."))?,
        None => 1,
    };
    let height: Option<i32> = match args.get(1) {
        Some(h) => Some(h.parse().map_err(|_| format!("Invalid height '{h}'."))?),
        None => None,
    };
    let (center, world) = here(uuid)?;
    let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
    let (min, max) = util::vertical_remove_box(center, size, height, above, min_y, max_y_excl, config().max_blocks)?;
    let air = pattern::parse("minecraft:air")?;
    submit(uuid, &world, RegionOp::Fill(FillOp { min: min.wit(), max: max.wit(), pattern: air }))?;
    let dir_label = if above { "above" } else { "below" };
    reply(Some(uuid), &format!("<gray>Removing blocks {dir_label} (</gray><light_purple>{}</light_purple> <gray>block(s))...</gray>", volume(min, max)));
    Ok(())
}

fn cmd_copy(uuid: &str, cut: bool) -> Result<(), String> {
    require(uuid, if cut { NODE_CLIP_CUT } else { NODE_CLIP_COPY })?;
    let (origin, _) = here(uuid)?;
    let (world, min, max) = selection(uuid)?;
    submit(uuid, &world, RegionOp::Copy(CopyOp { min: min.wit(), max: max.wit(), origin: origin.wit(), cut }))?;
    reply(Some(uuid), if cut { "<gray>Cutting...</gray>" } else { "<gray>Copying...</gray>" });
    Ok(())
}

fn cmd_paste(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_CLIP_PASTE)?;
    let skip_air = args.first().is_some_and(|a| a == "-a");
    let (at, world) = here(uuid)?;
    submit(uuid, &world, RegionOp::Paste(PasteOp { at: at.wit(), skip_air }))?;
    reply(Some(uuid), "<gray>Pasting...</gray>");
    Ok(())
}

/// Parse a rotation angle (any integer multiple of 90, e.g. `90`, `-90`, `180`, `270`, `360`)
/// into clockwise quarter-turns in `0..4`.
fn parse_rotation(arg: &str) -> Result<u8, String> {
    let angle: i32 = arg.parse().map_err(|_| "Usage: //rotate <90|180|270>".to_string())?;
    if angle % 90 != 0 {
        return Err("Usage: //rotate <90|180|270>".into());
    }
    Ok((angle.rem_euclid(360) / 90) as u8)
}

fn cmd_rotate(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_CLIP_ROTATE)?;
    let arg = args.first().map(String::as_str).ok_or("Usage: //rotate <90|180|270>")?;
    let turns = parse_rotation(arg)?;
    if turns == 0 {
        region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?;
        reply(Some(uuid), "Rotated the clipboard by <white>0°</white><light_purple>.</light_purple>");
        return Ok(());
    }
    region_jobs::rotate_clipboard(uuid, turns)?;
    reply(Some(uuid), &format!("Rotated the clipboard by <white>{}°</white><light_purple>.</light_purple>", u32::from(turns) * 90));
    Ok(())
}

fn cmd_flip(uuid: &str, args: &[String]) -> Result<(), String> {
    require(uuid, NODE_CLIP_FLIP)?;
    let (_, _, yaw, pitch) = here_full(uuid)?;
    let dir = match args.first() {
        Some(token) => Direction::parse(token, yaw, pitch)?,
        None => Direction::from_look(yaw, pitch),
    };
    let axis = clipboard::Axis::from_direction(dir);
    let clip = region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?;
    let flipped = clipboard::flip(&clip, axis)?;
    region_jobs::set_clipboard(uuid, &flipped)?;
    reply(Some(uuid), &format!("Flipped the clipboard <gray>(</gray><white>{}</white><gray>).</gray>", axis.name()));
    Ok(())
}

fn held_brush_item(uuid: &str) -> Result<String, String> {
    let stack = inventory::held_item(uuid).ok_or("Hold an item in your main hand to bind a brush.")?;
    let name = inventory::item_name(&stack).ok_or("Hold an item in your main hand to bind a brush.")?;
    if name == "minecraft:air" {
        return Err("Hold an item in your main hand to bind a brush.".into());
    }
    if name == wand_name(&config().wand_item) {
        return Err("Cannot bind a brush to the selection wand.".into());
    }
    Ok(name)
}

fn set_brush_mask(uuid: &str, mask: Option<(pattern::GuestMask, String)>) -> Result<(), String> {
    require(uuid, NODE_BRUSH_MASK)?;
    let item = held_brush_item(uuid)?;
    let updated = with_state(|s| {
        let b = s.brushes.get_mut(uuid).and_then(|m| m.get_mut(&item))?;
        match &mask {
            Some((parsed, text)) => {
                b.mask = Some(parsed.clone());
                b.mask_text = Some(text.clone());
            }
            None => {
                b.mask = None;
                b.mask_text = None;
            }
        }
        Some(())
    });
    if updated.is_none() {
        return Err(format!("No brush bound to {item}. Bind one first with //brush."));
    }
    match mask {
        Some((_, text)) => reply(Some(uuid), &format!("Brush mask set to <white>'{text}'</white> <gray>on</gray> <white>{item}</white><light_purple>.</light_purple>")),
        None => reply(Some(uuid), &format!("Brush mask cleared on <white>{item}</white><light_purple>.</light_purple>")),
    }
    Ok(())
}

fn cmd_mask(uuid: &str, args: &[String]) -> Result<(), String> {
    let mask = match args.first() {
        None => None,
        Some(m) => Some((pattern::parse_guest_mask(m)?, m.clone())),
    };
    set_brush_mask(uuid, mask)
}

fn cmd_brush(uuid: &str, args: &[String]) -> Result<(), String> {
    require_any(uuid, NODES_BRUSH)?;
    match brush::parse_args(args)? {
        brush::BrushCommand::Bind(b) => {
            require(uuid, b.permission_node())?;
            let item = held_brush_item(uuid)?;
            let desc = b.describe();
            with_state(|s| {
                s.brushes.entry(uuid.to_string()).or_default().insert(item.clone(), b);
            });
            reply(Some(uuid), &format!("Bound <white>{desc}</white> <gray>to</gray> <white>{item}</white><light_purple>.</light_purple>"));
            Ok(())
        }
        brush::BrushCommand::Unbind => {
            let item = held_brush_item(uuid)?;
            let removed = with_state(|s| {
                s.brushes.get_mut(uuid).and_then(|map| map.remove(&item)).is_some()
            });
            if removed {
                reply(Some(uuid), &format!("Unbound brush from <white>{item}</white><light_purple>.</light_purple>"));
            } else {
                reply(Some(uuid), &format!("<yellow>No brush bound to</yellow> <white>{item}</white><yellow>.</yellow>"));
            }
            Ok(())
        }
        brush::BrushCommand::Info => {
            let bound: Vec<(String, String)> = with_state(|s| {
                s.brushes
                    .get(uuid)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.describe())).collect())
                    .unwrap_or_default()
            });
            if bound.is_empty() {
                reply(Some(uuid), "<yellow>No brushes bound.</yellow>");
            } else {
                for (item, desc) in bound {
                    reply(Some(uuid), &format!("<white>{item}</white><dark_gray>:</dark_gray> <gray>{desc}</gray>"));
                }
            }
            Ok(())
        }
        brush::BrushCommand::Mask(mask) => set_brush_mask(uuid, mask),
        brush::BrushCommand::Size(radius) => {
            require(uuid, NODE_BRUSH_SIZE)?;
            let item = held_brush_item(uuid)?;
            let res = with_state(|s| match s.brushes.get_mut(uuid).and_then(|m| m.get_mut(&item)) {
                Some(b) => {
                    b.set_size(radius)?;
                    Ok(b.describe())
                }
                None => Err(format!("No brush bound to {item}. Bind one first with //brush.")),
            })?;
            reply(Some(uuid), &format!("Updated <white>{item}</white><dark_gray>:</dark_gray> <gray>{res}.</gray>"));
            Ok(())
        }
        brush::BrushCommand::Material(pat, text) => {
            require(uuid, NODE_BRUSH_MATERIAL)?;
            let item = held_brush_item(uuid)?;
            let res = with_state(|s| match s.brushes.get_mut(uuid).and_then(|m| m.get_mut(&item)) {
                Some(b) => {
                    b.set_material(pat, text)?;
                    Ok(b.describe())
                }
                None => Err(format!("No brush bound to {item}. Bind one first with //brush.")),
            })?;
            reply(Some(uuid), &format!("Updated <white>{item}</white><dark_gray>:</dark_gray> <gray>{res}.</gray>"));
            Ok(())
        }
        brush::BrushCommand::Range(dist) => {
            require(uuid, NODE_BRUSH_RANGE)?;
            let item = held_brush_item(uuid)?;
            let res = with_state(|s| match s.brushes.get_mut(uuid).and_then(|m| m.get_mut(&item)) {
                Some(b) => {
                    b.set_range(dist)?;
                    Ok(b.describe())
                }
                None => Err(format!("No brush bound to {item}. Bind one first with //brush.")),
            })?;
            reply(Some(uuid), &format!("Updated <white>{item}</white><dark_gray>:</dark_gray> <gray>{res}.</gray>"));
            Ok(())
        }
    }
}

fn cmd_history(uuid: &str, forward: bool) -> Result<(), String> {
    require_any(uuid, if forward { NODES_REDO } else { NODES_UNDO })?;
    let (_, world) = here(uuid)?;
    submit(uuid, &world, if forward { RegionOp::Redo } else { RegionOp::Undo })?;
    reply(Some(uuid), if forward { "<gray>Redoing...</gray>" } else { "<gray>Undoing...</gray>" });
    Ok(())
}

fn cmd_cancel(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_CANCEL)?;
    let job_ids = with_state(|s| s.active_jobs.remove(uuid).unwrap_or_default());
    let mut cancelled = 0usize;
    for id in job_ids {
        if region_jobs::cancel_job(id) {
            cancelled += 1;
        }
    }
    if cancelled == 0 {
        return Err("No active region jobs to cancel.".into());
    }
    reply(Some(uuid), &format!("<yellow>Cancelled</yellow> <white>{cancelled}</white> <yellow>region job(s).</yellow>"));
    Ok(())
}

fn cmd_schem(uuid: &str, args: &[String]) -> Result<(), String> {
    let name = args.get(1);
    match args.first().map(String::as_str) {
        Some("save") => schem_save(uuid, name.ok_or("Usage: //schem save <name>")?),
        Some("load") => schem_load(uuid, name.ok_or("Usage: //schem load <name>")?),
        Some("list") => schem_list(uuid),
        Some("delete") => schem_delete(uuid, name.ok_or("Usage: //schem delete <name>")?),
        _ => Err("Usage: //schem <save|load|list|delete> [name]".into()),
    }
}

fn schem_save(uuid: &str, name: &str) -> Result<(), String> {
    require_any(uuid, NODES_SCHEM_SAVE)?;
    let path = schem::path_for(name)?;
    let clip: ClipboardVolume = region_jobs::get_clipboard(uuid).ok_or(NOTHING_COPIED)?;
    let bytes = schem::encode(&clip)?;
    storage::write_file(&path, &bytes)?;
    reply(
        Some(uuid),
        &format!(
            "Saved schematic <white>'{name}'</white> <gray>(</gray><white>{}x{}x{}</white><gray>, </gray><white>{}</white> <gray>bytes).</gray>",
            clip.width,
            clip.height,
            clip.length,
            bytes.len()
        ),
    );
    Ok(())
}

fn schem_load(uuid: &str, name: &str) -> Result<(), String> {
    require_any(uuid, NODES_SCHEM_LOAD)?;
    let path = schem::path_for(name)?;
    let bytes = storage::read_file(&path).ok_or_else(|| format!("No schematic named '{name}'."))?;
    let clip = schem::decode(&bytes, config().max_blocks)?;
    let (w, h, l) = (clip.width, clip.height, clip.length);
    region_jobs::set_clipboard(uuid, &clip)?;
    reply(Some(uuid), &format!("Loaded schematic <white>'{name}'</white> <gray>(</gray><white>{w}x{h}x{l}</white><gray>) into the clipboard.</gray>"));
    Ok(())
}

fn schem_list(uuid: &str) -> Result<(), String> {
    require(uuid, NODE_SCHEM_LIST)?;
    let names = schem::names(storage::list_files(schem::DIR));
    let text = if names.is_empty() {
        "<yellow>No schematics saved.</yellow>".to_string()
    } else {
        format!("Schematics<dark_gray>:</dark_gray> <white>{}</white>", names.join(", "))
    };
    reply(Some(uuid), &text);
    Ok(())
}

fn schem_delete(uuid: &str, name: &str) -> Result<(), String> {
    require(uuid, NODE_SCHEM_DELETE)?;
    let path = schem::path_for(name)?;
    if !storage::remove_file(&path) {
        return Err(format!("No schematic named '{name}'."));
    }
    reply(Some(uuid), &format!("Deleted schematic <white>'{name}'</white><light_purple>.</light_purple>"));
    Ok(())
}

/// The message a finished (or cancelled) job sends its owner.
#[cfg(test)]
fn finished_message(kind: JobKind, changed: u64, cancelled: bool) -> String {
    let text = match kind {
        JobKind::Fill | JobKind::SetBlocks => format!("Set: {changed} block(s) changed."),
        JobKind::Replace => format!("Replaced: {changed} block(s) changed."),
        JobKind::Copy => format!("Copied {changed} block(s)."),
        JobKind::Cut => format!("Cut {changed} block(s)."),
        JobKind::Paste => format!("Pasted: {changed} block(s) changed."),
        JobKind::Undo => format!("Undone: {changed} block(s) changed."),
        JobKind::Redo => format!("Redone: {changed} block(s) changed."),
    };
    if cancelled { format!("Cancelled. {text}") } else { text }
}

fn finished_message_styled(kind: JobKind, changed: u64, cancelled: bool) -> String {
    let text = match kind {
        JobKind::Fill | JobKind::SetBlocks => format!("Set<dark_gray>:</dark_gray> <white>{changed}</white> <gray>block(s) changed.</gray>"),
        JobKind::Replace => format!("Replaced<dark_gray>:</dark_gray> <white>{changed}</white> <gray>block(s) changed.</gray>"),
        JobKind::Copy => format!("Copied <white>{changed}</white> <gray>block(s).</gray>"),
        JobKind::Cut => format!("Cut <white>{changed}</white> <gray>block(s).</gray>"),
        JobKind::Paste => format!("Pasted<dark_gray>:</dark_gray> <white>{changed}</white> <gray>block(s) changed.</gray>"),
        JobKind::Undo => format!("Undone<dark_gray>:</dark_gray> <white>{changed}</white> <gray>block(s) changed.</gray>"),
        JobKind::Redo => format!("Redone<dark_gray>:</dark_gray> <white>{changed}</white> <gray>block(s) changed.</gray>"),
    };
    if cancelled { format!("<yellow>Cancelled.</yellow> {text}") } else { text }
}

/// Whether the selection wand intercepts clicks in `game_mode`. Only Creative
/// mode uses the wand; Survival and Adventure keep ordinary block use so the
/// wooden axe still chops trees and interacts normally.
fn wand_intercepts(game_mode: &str) -> bool {
    game_mode == "creative"
}

/// A wand click accepts `worldedit.selection.pos` or `worldedit.wand`, so a
/// player granted only the `//wand` node still gets a working wand.
fn wand_permitted(selection_pos: bool, wand: bool) -> bool {
    selection_pos || wand
}

/// Wand in Creative mode: a left click on a block with the wand is position 1,
/// a right click position 2. The click is cancelled, so the block is neither
/// broken nor used. Other game modes leave the click to vanilla.
fn wand_click(e: &mut PlayerInteractEvent) {
    let first = match e.action {
        InteractAction::LeftClickBlock => true,
        InteractAction::RightClickBlock => false,
        _ => return,
    };
    let (Some(block), Some(item)) = (e.pos.as_ref(), e.item.as_deref()) else { return };
    if item.is_empty() {
        return;
    }
    let Some(item_id) = inventory::item_name(item) else { return };
    if !with_state(|s| s.wand_id == item_id) {
        return;
    }
    let selection_pos =
        allowed(&e.player, NODE_SELECT) || player::has_permission(&e.player, NODE_SELECT);
    let wand = allowed(&e.player, NODE_WAND) || player::has_permission(&e.player, NODE_WAND);
    if !wand_permitted(selection_pos, wand) {
        return;
    }
    let Some(info) = server::get_player_info(&e.player) else { return };
    if !wand_intercepts(&info.game_mode) {
        return;
    }
    let Some(world) = player::world_of(&e.player) else { return };
    let msg = set_point(&e.player, &world, first, Pos { x: block.x, y: block.y, z: block.z });
    e.cancelled = true;
    reply(Some(&e.player), &msg);
}

/// Brush: right-clicking air or a block with a bound item paints the brush shape
/// at the targeted block via a paced `SetBlocks` job.
fn brush_click(e: &mut PlayerInteractEvent) {
    if !matches!(e.action, InteractAction::RightClickAir | InteractAction::RightClickBlock) {
        return;
    }
    if matches!(e.hand, Some(Hand::OffHand)) {
        return;
    }
    let Some(item) = e.item.as_deref() else { return };
    let Some(item_name) = inventory::item_name(item) else { return };
    let uuid = e.player.clone();
    let Some(b) = with_state(|s| s.brushes.get(&uuid).and_then(|m| m.get(&item_name)).cloned()) else {
        return;
    };
    if !allowed(&uuid, b.permission_node()) {
        return;
    }
    let Some(info) = server::get_player_info(&uuid) else { return };
    if !wand_intercepts(&info.game_mode) {
        return;
    }
    let Some(world) = player::world_of(&uuid) else { return };
    let target = match e.action {
        InteractAction::RightClickBlock => e.pos.clone().or_else(|| player::get_target_block_exact(&uuid, b.range)),
        _ => player::get_target_block_exact(&uuid, b.range),
    };
    let Some(target) = target else {
        e.cancelled = true;
        reply(Some(&uuid), "<red>No block in sight.</red>");
        return;
    };
    let center = Pos { x: target.x, y: target.y, z: target.z };
    let cfg_max = config().max_blocks;
    let cap = geometry::effective_cap(cfg_max);
    let seed = shape_seed(center, 0x4252_5553);
    e.cancelled = true;
    if let brush::BrushShape::Clipboard { skip_air, use_origin } = b.shape {
        let Some(clip) = region_jobs::get_clipboard(&uuid) else {
            reply_err(Some(&uuid), NOTHING_COPIED);
            return;
        };
        if let Some(mask) = &b.mask {
            let read_cap = region::effective_read_cap(cfg_max);
            match brush::clipboard_blocks(center, &clip, use_origin, skip_air, cap.min(read_cap)) {
                Ok(candidates) => {
                    let wit_positions: Vec<_> = candidates.iter().map(|(p, _)| p.wit()).collect();
                    let states = world::get_blocks(&world, &wit_positions);
                    if let Err(err) = region::validate_read_states(&states, candidates.len()) {
                        reply_err(Some(&uuid), &err);
                        return;
                    }
                    let blocks: Vec<_> = candidates
                        .into_iter()
                        .zip(states.iter())
                        .filter(|(_, existing)| region::matches_guest_mask(existing, mask))
                        .map(|((pos, state), _)| (pos.wit(), state))
                        .collect();
                    if blocks.is_empty() {
                        reply(Some(&uuid), "<yellow>No blocks matched the brush mask.</yellow>");
                    } else if let Err(err) = submit(&uuid, &world, RegionOp::SetBlocks(blocks)) {
                        reply_err(Some(&uuid), &err);
                    }
                }
                Err(err) => reply_err(Some(&uuid), &err),
            }
        } else {
            let at = brush::clipboard_paste_at(center, &clip, use_origin);
            if let Err(err) = submit(&uuid, &world, RegionOp::Paste(PasteOp { at: at.wit(), skip_air })) {
                reply_err(Some(&uuid), &err);
            }
        }
        return;
    }
    let clip_for_pattern = if matches!(b.pattern, Some(pattern::Pattern::Clipboard)) {
        region_jobs::get_clipboard(&uuid)
    } else {
        None
    };
    let blocks = match b.shape {
        brush::BrushShape::Smooth { radius, iterations } => {
            let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
            let y_lo = center.y.saturating_sub(radius).max(min_y);
            let y_hi = center.y.saturating_add(radius).min(max_y_excl.saturating_sub(1));
            if y_lo > y_hi {
                Err("Brush area is outside world build height.".into())
            } else {
                let min = Pos {
                    x: center.x.saturating_sub(radius),
                    y: y_lo,
                    z: center.z.saturating_sub(radius),
                };
                let max = Pos {
                    x: center.x.saturating_add(radius),
                    y: y_hi,
                    z: center.z.saturating_add(radius),
                };
                let read_cap = region::effective_read_cap(cfg_max);
                region::box_positions(min, max, cap.min(read_cap)).and_then(|positions| {
                    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
                    let states = world::get_blocks(&world, &wit_positions);
                    region::validate_read_states(&states, positions.len())?;
                    region::build_smooth(min, max, &states, iterations, b.mask.as_ref())
                })
            }
        }
        brush::BrushShape::Gravity { radius, from_max_y } => {
            let (min_y, max_y_excl) = world::height_range(&world).unwrap_or((-64, 320));
            let y_lo = center.y.saturating_sub(radius).max(min_y);
            let y_hi = if from_max_y {
                max_y_excl.saturating_sub(1)
            } else {
                center.y.saturating_add(radius).min(max_y_excl.saturating_sub(1))
            };
            if y_lo > y_hi {
                Err("Brush area is outside world build height.".into())
            } else {
                let min = Pos {
                    x: center.x.saturating_sub(radius),
                    y: y_lo,
                    z: center.z.saturating_sub(radius),
                };
                let max = Pos {
                    x: center.x.saturating_add(radius),
                    y: y_hi,
                    z: center.z.saturating_add(radius),
                };
                let read_cap = region::effective_read_cap(cfg_max);
                region::box_positions(min, max, cap.min(read_cap)).and_then(|positions| {
                    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
                    let states = world::get_blocks(&world, &wit_positions);
                    region::validate_read_states(&states, positions.len())?;
                    Ok(region::build_gravity(min, max, &states, b.mask.as_ref()))
                })
            }
        }
        _ => match &b.mask {
            None => b.generate(center, cap, seed, clip_for_pattern.as_ref()),
            Some(mask) => {
                let read_cap = region::effective_read_cap(cfg_max);
                b.positions(center, cap.min(read_cap)).and_then(|positions| {
                    let wit_positions: Vec<_> = positions.iter().map(|p| p.wit()).collect();
                    let states = world::get_blocks(&world, &wit_positions);
                    region::validate_read_states(&states, positions.len())?;
                    let filtered = region::filter_positions_by_mask(positions, &states, mask);
                    b.apply_pattern(filtered, center, seed, clip_for_pattern.as_ref())
                })
            }
        },
    };
    match blocks {
        Ok(blocks) if blocks.is_empty() => {
            let msg = match b.shape {
                brush::BrushShape::Smooth { .. } => "<yellow>Area is already smooth.</yellow>",
                brush::BrushShape::Gravity { .. } => "<yellow>No blocks needed settling.</yellow>",
                _ => "<yellow>No blocks matched the brush mask.</yellow>",
            };
            reply(Some(&uuid), msg);
        }
        Ok(blocks) => {
            if let Err(err) = submit(&uuid, &world, RegionOp::SetBlocks(blocks)) {
                reply_err(Some(&uuid), &err);
            }
        }
        Err(err) => reply_err(Some(&uuid), &err),
    }
}

fn job_finished(e: &RegionJobFinishedEvent) {
    forget_job(&e.owner, e.job_id);
    reply(Some(&e.owner), &finished_message_styled(e.kind, e.changed, e.cancelled));
}

const DIRECTIONS: &[&str] = &["north", "south", "east", "west", "up", "down"];

fn filter_prefix(candidates: &[&str], prefix: &str) -> Vec<String> {
    candidates.iter().filter(|c| c.starts_with(prefix)).map(|c| (*c).to_string()).collect()
}

struct Builder;

impl Guest for Builder {
    fn on_enable() {
        events::register(EventKind::PlayerInteract, Priority::Normal, false);
        events::register(EventKind::RegionJobFinished, Priority::Normal, false);
        let config = match storage::read_config(CONFIG_FILE) {
            Some(text) => serde_yaml::from_str::<Config>(&text).unwrap_or_else(|e| {
                log::log(log::Level::Warn, &format!("builder: {CONFIG_FILE} unreadable ({e}), using the defaults"));
                Config::default()
            }),
            None => Config::default(),
        };
        let wand_id = wand_name(&config.wand_item);
        *STATE.lock() = Some(State {
            config,
            wand_id,
            selections: BTreeMap::new(),
            active_jobs: BTreeMap::new(),
            brushes: BTreeMap::new(),
        });
    }

    fn on_event(_handler: u32, event: Event) -> Event {
        match event {
            Event::PlayerInteract(mut e) => {
                wand_click(&mut e);
                if !e.cancelled {
                    brush_click(&mut e);
                }
                Event::PlayerInteract(e)
            }
            Event::RegionJobFinished(e) => {
                job_finished(&e);
                Event::RegionJobFinished(e)
            }
            other => other,
        }
    }

    fn on_command(sender: CommandSender, name: String, args: Vec<String>) -> bool {
        if !COMMANDS.contains(&name.as_str()) {
            return false;
        }
        let result = match caller(&sender) {
            Err(message) => Err(message),
            Ok(uuid) => match name.as_str() {
                "/wand" => cmd_wand(&uuid),
                "/pos1" => cmd_pos(&uuid, true, &args),
                "/pos2" => cmd_pos(&uuid, false, &args),
                "/hpos1" => cmd_hpos(&uuid, true),
                "/hpos2" => cmd_hpos(&uuid, false),
                "/sel" => cmd_sel(&uuid),
                "/size" => cmd_size(&uuid),
                "/expand" => cmd_expand(&uuid, &args),
                "/contract" => cmd_contract(&uuid, &args),
                "/shift" => cmd_shift(&uuid, &args),
                "/outset" => cmd_outset_inset(&uuid, &args, true),
                "/inset" => cmd_outset_inset(&uuid, &args, false),
                "/set" => cmd_set(&uuid, &args),
                "/replace" => cmd_replace(&uuid, &args),
                "/walls" => cmd_walls(&uuid, &args),
                "/faces" | "/outline" => cmd_faces(&uuid, &args),
                "/center" => cmd_center(&uuid, &args),
                "/overlay" => cmd_overlay(&uuid, &args),
                "/naturalize" => cmd_naturalize(&uuid),
                "/hollow" => cmd_hollow(&uuid, &args),
                "/smooth" => cmd_smooth(&uuid, &args),
                "/line" => cmd_line(&uuid, &args),
                "/sphere" => cmd_sphere(&uuid, &args, false),
                "/hsphere" => cmd_sphere(&uuid, &args, true),
                "/cyl" => cmd_cyl(&uuid, &args, false),
                "/hcyl" => cmd_cyl(&uuid, &args, true),
                "/cone" => cmd_cone(&uuid, &args, false),
                "/hcone" => cmd_cone(&uuid, &args, true),
                "/pyramid" => cmd_pyramid(&uuid, &args, false),
                "/hpyramid" => cmd_pyramid(&uuid, &args, true),
                "/count" => cmd_count(&uuid, &args),
                "/distr" => cmd_distr(&uuid, &args),
                "/stack" => cmd_stack(&uuid, &args),
                "/move" => cmd_move(&uuid, &args),
                "/drain" => cmd_drain(&uuid, &args),
                "/fixwater" => cmd_fix_fluid(&uuid, &args, "minecraft:water", NODE_FIXWATER, "water"),
                "/fixlava" => cmd_fix_fluid(&uuid, &args, "minecraft:lava", NODE_FIXLAVA, "lava"),
                "/thaw" => cmd_thaw(&uuid, &args),
                "/snow" => cmd_snow(&uuid, &args),
                "/green" => cmd_green(&uuid, &args),
                "/flora" => cmd_flora(&uuid, &args),
                "/fill" => cmd_fill(&uuid, &args, false),
                "/fillr" => cmd_fill(&uuid, &args, true),
                "/extinguish" | "/ex" => cmd_extinguish(&uuid, &args),
                "/removenear" => cmd_removenear(&uuid, &args),
                "/replacenear" => cmd_replacenear(&uuid, &args),
                "/removeabove" => cmd_remove_vertical(&uuid, &args, true),
                "/removebelow" => cmd_remove_vertical(&uuid, &args, false),
                "/copy" => cmd_copy(&uuid, false),
                "/cut" => cmd_copy(&uuid, true),
                "/paste" => cmd_paste(&uuid, &args),
                "/rotate" => cmd_rotate(&uuid, &args),
                "/flip" => cmd_flip(&uuid, &args),
                "/brush" | "/br" => cmd_brush(&uuid, &args),
                "/mask" => cmd_mask(&uuid, &args),
                "/undo" => cmd_history(&uuid, false),
                "/redo" => cmd_history(&uuid, true),
                "/cancel" => cmd_cancel(&uuid),
                "/schem" => cmd_schem(&uuid, &args),
                _ => Ok(()),
            },
        };
        if let Err(message) = result {
            reply_err(sender.player.as_deref(), &message);
        }
        true
    }

    fn on_tab_complete(sender: CommandSender, name: String, args: Vec<String>) -> Vec<String> {
        let Ok(uuid) = caller(&sender) else {
            return Vec::new();
        };
        let prefix = args.last().map(String::as_str).unwrap_or("");
        match (name.as_str(), args.len()) {
            ("/schem", 1) => {
                let mut subs = Vec::new();
                if require_any(&uuid, NODES_SCHEM_SAVE).is_ok() {
                    subs.push("save");
                }
                if require_any(&uuid, NODES_SCHEM_LOAD).is_ok() {
                    subs.push("load");
                }
                if require(&uuid, NODE_SCHEM_LIST).is_ok() {
                    subs.push("list");
                }
                if require(&uuid, NODE_SCHEM_DELETE).is_ok() {
                    subs.push("delete");
                }
                filter_prefix(&subs, prefix)
            }
            ("/schem", 2) => {
                let ok = match args[0].as_str() {
                    "save" => require_any(&uuid, NODES_SCHEM_SAVE).is_ok(),
                    "load" => require_any(&uuid, NODES_SCHEM_LOAD).is_ok(),
                    "delete" => require(&uuid, NODE_SCHEM_DELETE).is_ok(),
                    _ => false,
                };
                if !ok {
                    return Vec::new();
                }
                schem::names(storage::list_files(schem::DIR))
                    .into_iter()
                    .filter(|n| n.starts_with(prefix))
                    .collect()
            }
            ("/rotate", 1) if require(&uuid, NODE_CLIP_ROTATE).is_ok() => {
                filter_prefix(&["90", "180", "270", "-90"], prefix)
            }
            ("/flip", 1) if require(&uuid, NODE_CLIP_FLIP).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/paste", 1) if require(&uuid, NODE_CLIP_PASTE).is_ok() => filter_prefix(&["-a"], prefix),
            ("/distr", 1) if require(&uuid, NODE_DISTR).is_ok() => filter_prefix(&["-d"], prefix),
            ("/stack", 2) if require(&uuid, NODE_STACK).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/stack", 3 | 4) if require(&uuid, NODE_STACK).is_ok() => filter_prefix(&["-a", "-s"], prefix),
            ("/move", 2) if require(&uuid, NODE_MOVE).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/move", 3 | 4) if require(&uuid, NODE_MOVE).is_ok() => filter_prefix(&["-a", "-s"], prefix),
            ("/drain", 1 | 2) if require(&uuid, NODE_DRAIN).is_ok() => filter_prefix(&["-w"], prefix),
            ("/green", 1 | 2) if require(&uuid, NODE_GREEN).is_ok() => filter_prefix(&["-f"], prefix),
            ("/brush" | "/br", 1) if require_any(&uuid, NODES_BRUSH).is_ok() => {
                filter_prefix(
                    &[
                        "sphere",
                        "cyl",
                        "smooth",
                        "gravity",
                        "clipboard",
                        "size",
                        "material",
                        "range",
                        "mask",
                        "none",
                        "info",
                    ],
                    prefix,
                )
            }
            ("/brush" | "/br", 2) if require_any(&uuid, NODES_BRUSH).is_ok() => match args[0].as_str() {
                "sphere" | "s" | "cyl" | "cylinder" | "c" => filter_prefix(&["-h", "#clipboard"], prefix),
                "gravity" | "grav" => filter_prefix(&["-h"], prefix),
                "clipboard" | "copy" => filter_prefix(&["-a", "-o"], prefix),
                "material" | "mat" => filter_prefix(&["#clipboard"], prefix),
                _ => Vec::new(),
            },
            ("/brush" | "/br", 3) if require_any(&uuid, NODES_BRUSH).is_ok() => match args[0].as_str() {
                "gravity" | "grav" => filter_prefix(&["-h"], prefix),
                "clipboard" | "copy" => filter_prefix(&["-a", "-o"], prefix),
                _ => Vec::new(),
            },
            (
                "/set" | "/walls" | "/faces" | "/outline" | "/center" | "/overlay" | "/hollow" | "/line" | "/sphere"
                | "/hsphere" | "/cyl" | "/hcyl" | "/cone" | "/hcone" | "/pyramid" | "/hpyramid" | "/fill" | "/fillr",
                1,
            ) if prefix.starts_with('#') => filter_prefix(&["#clipboard"], prefix),
            ("/hollow", 2) if prefix.starts_with('#') => filter_prefix(&["#clipboard"], prefix),
            ("/expand", 1) if require(&uuid, NODE_EXPAND).is_ok() => filter_prefix(&["vert"], prefix),
            ("/expand", 2 | 3) if require(&uuid, NODE_EXPAND).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/contract", 2 | 3) if require(&uuid, NODE_CONTRACT).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/shift", 2) if require(&uuid, NODE_SHIFT).is_ok() => filter_prefix(DIRECTIONS, prefix),
            ("/outset", 1) if require(&uuid, NODE_OUTSET).is_ok() => filter_prefix(&["-h", "-v"], prefix),
            ("/inset", 1) if require(&uuid, NODE_INSET).is_ok() => filter_prefix(&["-h", "-v"], prefix),
            _ => Vec::new(),
        }
    }

    fn on_task(_task: u32) {}

    fn on_disable() {}
}

bindings::export!(Builder with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_and_volume_handle_order_and_extremes() {
        let a = Pos { x: 10, y: -5, z: 3 };
        let b = Pos { x: -2, y: 8, z: 3 };
        let (min, max) = corners(a, b);
        assert_eq!(min, Pos { x: -2, y: -5, z: 3 });
        assert_eq!(max, Pos { x: 10, y: 8, z: 3 });
        assert_eq!(volume(min, max), 13 * 14 * 1);

        // Extreme coordinates spanning i32 range must saturate instead of wrapping.
        let huge = volume(
            Pos { x: i32::MIN, y: i32::MIN, z: i32::MIN },
            Pos { x: i32::MAX, y: i32::MAX, z: i32::MAX },
        );
        assert_eq!(huge, u64::MAX);
    }

    #[test]
    fn wand_name_adds_default_namespace() {
        assert_eq!(wand_name("wooden_axe"), "minecraft:wooden_axe");
        assert_eq!(wand_name("minecraft:stick"), "minecraft:stick");
        assert_eq!(wand_name("custom:wand"), "custom:wand");
    }

    #[test]
    fn parse_rotation_handles_multiples_and_negatives() {
        assert_eq!(parse_rotation("90").unwrap(), 1);
        assert_eq!(parse_rotation("180").unwrap(), 2);
        assert_eq!(parse_rotation("270").unwrap(), 3);
        assert_eq!(parse_rotation("-90").unwrap(), 3);
        assert_eq!(parse_rotation("-180").unwrap(), 2);
        assert_eq!(parse_rotation("-270").unwrap(), 1);
        assert_eq!(parse_rotation("0").unwrap(), 0);
        assert_eq!(parse_rotation("360").unwrap(), 0);
        assert_eq!(parse_rotation("450").unwrap(), 1);
        assert!(parse_rotation("45").is_err());
        assert!(parse_rotation("abc").is_err());
    }

    #[test]
    fn finished_message_formats_all_kinds() {
        assert_eq!(finished_message(JobKind::Fill, 10, false), "Set: 10 block(s) changed.");
        assert_eq!(finished_message(JobKind::SetBlocks, 5, true), "Cancelled. Set: 5 block(s) changed.");
        assert_eq!(finished_message(JobKind::Replace, 3, false), "Replaced: 3 block(s) changed.");
        assert_eq!(finished_message(JobKind::Copy, 8, false), "Copied 8 block(s).");
        assert_eq!(finished_message(JobKind::Cut, 8, false), "Cut 8 block(s).");
        assert_eq!(finished_message(JobKind::Paste, 12, false), "Pasted: 12 block(s) changed.");
        assert_eq!(finished_message(JobKind::Undo, 4, false), "Undone: 4 block(s) changed.");
        assert_eq!(finished_message(JobKind::Redo, 4, false), "Redone: 4 block(s) changed.");
    }

    #[test]
    fn filter_prefix_matches_expected_candidates() {
        assert_eq!(filter_prefix(DIRECTIONS, "n"), vec!["north"]);
        assert_eq!(filter_prefix(DIRECTIONS, ""), vec!["north", "south", "east", "west", "up", "down"]);
        assert!(filter_prefix(DIRECTIONS, "z").is_empty());
    }

    #[test]
    fn active_job_tracking_forgets_finished_jobs() {
        let owner = "00000000-0000-0000-0000-000000000001";
        with_state(|s| s.active_jobs.entry(owner.to_string()).or_default().extend([10, 11]));
        forget_job(owner, 10);
        let remaining = with_state(|s| s.active_jobs.get(owner).cloned());
        assert_eq!(remaining, Some(vec![11]));
        forget_job(owner, 11);
        let after = with_state(|s| s.active_jobs.get(owner).cloned());
        assert_eq!(after, None);
    }

    #[test]
    fn wand_only_intercepts_in_creative_mode() {
        assert!(wand_intercepts("creative"));
        assert!(!wand_intercepts("survival"));
        assert!(!wand_intercepts("adventure"));
        assert!(!wand_intercepts("spectator"));
        assert!(!wand_intercepts(""));
    }

    #[test]
    fn brush_click_uses_the_creative_only_gate() {
        assert!(wand_intercepts("creative"));
        assert!(!wand_intercepts("survival"));
        assert!(!wand_intercepts("adventure"));
    }

    #[test]
    fn wand_click_accepts_selection_or_wand_permission() {
        assert!(!wand_permitted(false, false));
        assert!(wand_permitted(true, false));
        assert!(wand_permitted(false, true));
        assert!(wand_permitted(true, true));
    }
}
