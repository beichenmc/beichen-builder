//! The `builder` guest (`builder.wasm`) on the live server: the selection, `//set`,
//! `//copy` then `//paste` (block for block), `//undo`, a 200,000-block `//set` paced over several
//! ticks, and the `//schem` save → load → save round trip (byte-identical).
//!
//! Commands are sent the way a vanilla client sends them: the `ChatCommand` packet carries the text after
//! the first slash, so `//set stone` is `/set stone` on the wire and `/rotate 90` is vanilla's `rotate 90`.
//! The guest is staged from `BEICHEN_PLUGIN_WASM_DIR` (the Cargo target dir: the
//! guest lives at `<dir>/wasm32-wasip2/{release,debug}/builder.wasm`). The tests skip when it is
//! not built; `BEICHEN_REQUIRE_PLUGIN_WASM=1` makes that a failure.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use beichen_testkit::{FakeClient, TestServer};
use mc_data::block::{Block, BlockState};
use mc_data::math::BlockPos;

/// The host's `region_jobs.blocks_per_tick` default: a job drains at most this many writes per tick.
const BLOCKS_PER_TICK: u64 = 50_000;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/profiles")
}

/// Every line the boot's subscriber wrote, shared with the test.
#[derive(Clone, Default)]
struct BootLog(Arc<Mutex<Vec<u8>>>);

impl BootLog {
    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock().expect("boot log")).lines().map(str::to_string).collect()
    }
}

impl io::Write for BootLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("boot log").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BootLog {
    type Writer = BootLog;
    fn make_writer(&'a self) -> BootLog {
        self.clone()
    }
}

/// Boot the `test-builder` fixture and install the guest, returning the lines the install logged at WARN and
/// above. `None` when the guest is not built.
fn boot_captured() -> Option<(TestServer, Vec<String>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let built = ["release", "debug"]
        .into_iter()
        .any(|p| beichen_testkit::plugin_wasm_dir(&root).join(p).join("builder.wasm").is_file());
    if !built {
        assert!(
            std::env::var("BEICHEN_REQUIRE_PLUGIN_WASM").is_err(),
            "the builder guest is not built and BEICHEN_REQUIRE_PLUGIN_WASM is set: \
             (cd plugins && cargo build --release -p builder --target wasm32-wasip2)"
        );
        eprintln!("skipping: builder.wasm absent");
        return None;
    }
    let mut srv = TestServer::with_profile_dir("test-builder", fixtures_dir()).expect("boot the builder fixture");
    let log = BootLog::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .without_time()
        .finish();
    tracing::subscriber::with_default(subscriber, || beichen_server::plugins::install(&mut srv.server));
    srv.setup_platform();
    Some((srv, log.lines()))
}

/// [`boot_captured`] without the captured lines.
fn boot() -> Option<TestServer> {
    boot_captured().map(|(srv, _)| srv)
}

/// A connected, opped builder user (operator level 4: every `worldedit.*` node).
fn staff(srv: &mut TestServer, name: &str) -> FakeClient {
    let uuid = beichen_net::offline_uuid(name);
    assert!(srv.server.core.ops.op(uuid, name, 4), "grant {name}");
    let path = srv.server.core.config.ops_file.clone();
    srv.server.core.ops.queue_save(&path).expect("queue ops.toml");
    beichen_world::fswriter::drain();
    let c = FakeClient::connect(srv, name);
    assert!(c.joined, "{name} did not reach play: {:?}", c.kicked);
    c
}

fn state_at(srv: &TestServer, p: BlockPos) -> BlockState {
    srv.server.overworld().world.block_state(p)
}

fn saw(c: &FakeClient, needle: &str) -> bool {
    c.chat.iter().any(|(who, text)| who == "*server*" && text.contains(needle))
}

/// Teleport the player to the block `(x, y, z)` through their own `/tp`, wait for the landing, then
/// run `cmd` and return the first server line sent in reply to it. A job's completion line can
/// follow that reply within the same two ticks, so it is not the newest line that is returned.
fn at(srv: &mut TestServer, c: &mut FakeClient, x: i32, y: i32, z: i32, cmd: &str) -> String {
    let tp = format!("tp {} {} {} {}", c.name, f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5);
    c.command(srv, &tp);
    let mut waited = 0u32;
    loop {
        let at_pos = srv
            .server
            .players.players
            .values()
            .find(|p| p.identity.name == c.name)
            .map(|p| (p.pos.x.floor() as i32, p.pos.y.floor() as i32, p.pos.z.floor() as i32));
        if at_pos == Some((x, y, z)) || waited >= 100 {
            break;
        }
        c.sync(srv, 1);
        waited += 1;
    }
    let sent = c.chat.len();
    c.command(srv, cmd);
    c.sync(srv, 2);
    c.chat.iter().skip(sent).find(|(who, _)| who == "*server*").map(|(_, text)| text.clone()).unwrap_or_default()
}

/// Tick until every queued job has finished; returns the number of ticks it took.
fn drain(srv: &mut TestServer, c: &mut FakeClient) -> u64 {
    let mut ticks = 0u64;
    while !srv.server.services.region_jobs.is_idle() {
        srv.tick();
        ticks += 1;
        assert!(ticks < 5000, "region jobs never drained");
    }
    c.sync(srv, 2);
    ticks
}

/// Tick until job `job` (of `total` cells) has left the queue. Returns the ticks it took and the most
/// writes any one tick drained after the call (writes the command's own sync already drained are not counted).
fn drain_paced(srv: &mut TestServer, c: &mut FakeClient, job: u64, total: u64) -> (u64, u64) {
    let mut prev = srv.server.services.region_jobs.progress(job).map_or(0, |(_, done, _)| done);
    let (mut ticks, mut most) = (0u64, 0u64);
    while !srv.server.services.region_jobs.is_idle() {
        srv.tick();
        ticks += 1;
        assert!(ticks < 5000, "region jobs never drained");
        // Gone from the queue means finished: every cell is done.
        let done = srv.server.services.region_jobs.progress(job).map_or(total, |(_, done, _)| done);
        most = most.max(done.saturating_sub(prev));
        prev = done;
    }
    c.sync(srv, 2);
    (ticks, most)
}

/// Every cell of the inclusive box `min..=max`, in Sponge order.
fn box_cells(min: (i32, i32, i32), max: (i32, i32, i32)) -> Vec<BlockPos> {
    let mut out = Vec::new();
    for y in min.1..=max.1 {
        for z in min.2..=max.2 {
            for x in min.0..=max.0 {
                out.push(BlockPos::new(x, y, z));
            }
        }
    }
    out
}

/// `//copy` then `//paste` reproduces a region block for block, `//undo` restores what the paste
/// replaced, and `//schem` round trips byte for byte.
#[test]
fn copy_paste_undo_and_schematic_round_trip() {
    let Some(mut srv) = boot() else { return };
    let mut c = staff(&mut srv, "Builder");

    // A 4x3x3 block of two states, drawn per cell from the job's seeded rng.
    let (min, max) = ((20, 202, 20), (23, 204, 22));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/pos1").contains("First position set"));
    assert!(at(&mut srv, &mut c, max.0, max.1, max.2, "/pos2").contains("Second position set"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/set 50%stone,50%andesite").contains("Setting 36"));
    drain(&mut srv, &mut c);
    assert!(saw(&c, "Set: 36 block(s) changed."));
    let source: Vec<BlockState> = box_cells(min, max).into_iter().map(|p| state_at(&srv, p)).collect();

    // Copy at the box's corner, paste with the player at (40, 202, 40): cell (0,0,0) lands on (40,202,40).
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/copy").contains("Copying"));
    drain(&mut srv, &mut c);
    let target = (40, 202, 40);
    let before: Vec<BlockState> = box_cells(target, (43, 204, 42)).into_iter().map(|p| state_at(&srv, p)).collect();
    assert!(at(&mut srv, &mut c, target.0, target.1, target.2, "/paste").contains("Pasting"));
    drain(&mut srv, &mut c);
    let pasted: Vec<BlockState> = box_cells(target, (43, 204, 42)).into_iter().map(|p| state_at(&srv, p)).collect();
    assert_eq!(pasted, source, "the paste reproduces the copied region block for block");

    // `//undo` puts back what the paste replaced; `//redo` pastes it again.
    assert!(at(&mut srv, &mut c, target.0, target.1, target.2, "/undo").contains("Undoing"));
    drain(&mut srv, &mut c);
    assert!(saw(&c, "Undone: 36 block(s) changed."));
    let undone: Vec<BlockState> = box_cells(target, (43, 204, 42)).into_iter().map(|p| state_at(&srv, p)).collect();
    assert_eq!(undone, before, "undo restores the cells the paste replaced");

    // Schematic: save, load, save again. The two files must be identical.
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/copy").contains("Copying"));
    drain(&mut srv, &mut c);
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/schem save roundtrip_a").contains("Saved schematic"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/schem load roundtrip_a").contains("Loaded schematic"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/schem save roundtrip_b").contains("Saved schematic"));
    let dir = srv.server.core.config.plugins_dir.clone().expect("the staged plugins dir").join("builder").join("schematics");
    let a = std::fs::read(dir.join("roundtrip_a.schem")).expect("first schematic");
    let b = std::fs::read(dir.join("roundtrip_b.schem")).expect("second schematic");
    assert_eq!(a, b, "save → load → save produces the same bytes");
}

/// A 200,000-block `//set` completes over several ticks, and no tick drains more than the per-tick
/// cap, read from the job's progress after every tick (so it takes at least `200,000 / 50,000` ticks).
#[test]
fn a_200k_block_set_is_paced_over_several_ticks() {
    let Some(mut srv) = boot() else { return };
    let mut c = staff(&mut srv, "Paver");

    // 100 x 50 x 40 = 200,000 blocks.
    let (min, max) = ((20, 202, 20), (119, 251, 59));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/pos1").contains("First position set"));
    assert!(at(&mut srv, &mut c, max.0, max.1, max.2, "/pos2").contains("Second position set"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/set stone").contains("Setting 200000 block(s)"));
    assert_eq!(srv.server.services.region_jobs.progress(1).map(|(_, _, total)| total), Some(200_000), "the set is job 1");
    let (ticks, most) = drain_paced(&mut srv, &mut c, 1, 200_000);
    assert!(most <= BLOCKS_PER_TICK, "a tick drained {most} writes, over the {BLOCKS_PER_TICK} cap");
    assert!(ticks >= 200_000 / BLOCKS_PER_TICK, "{ticks} ticks for 200,000 writes");
    assert!(saw(&c, "Set: 200000 block(s) changed."));
    let stone = mc_data::block::state_from_name_and_props("minecraft:stone", &[]).expect("stone");
    assert_eq!(state_at(&srv, BlockPos::new(min.0, min.1, min.2)), stone);
    assert_eq!(state_at(&srv, BlockPos::new(max.0, max.1, max.2)), stone);
}

/// The server lines sent in reply to `cmd` (the `ChatCommand` text, as a vanilla client sends it).
fn replies(srv: &mut TestServer, c: &mut FakeClient, cmd: &str) -> Vec<String> {
    let sent = c.chat.len();
    c.command(srv, cmd);
    c.sync(srv, 2);
    c.chat.iter().skip(sent).filter(|(who, _)| who == "*server*").map(|(_, text)| text.clone()).collect()
}

/// The guest's roots carry the double-slash convention (`//set` is the root `/set`), so none shadows a builtin at boot.
/// Vanilla's `/rotate` stays the builtin, and the clipboard rotate is `//rotate`.
#[test]
fn roots_carry_the_slash_and_vanilla_rotate_stays_vanilla() {
    let Some((mut srv, boot_log)) = boot_captured() else { return };
    let shadowed: Vec<&String> = boot_log.iter().filter(|l| l.contains("builder") && l.contains("shadows a builtin")).collect();
    assert!(shadowed.is_empty(), "the builder roots shadow a builtin at boot: {shadowed:?}");
    for root in ["/wand", "/pos1", "/pos2", "/sel", "/size", "/set", "/replace", "/copy", "/cut", "/paste", "/rotate", "/undo", "/redo", "/schem"] {
        assert!(srv.server.services.plugin_commands.iter().any(|c| c == root), "{root} is not declared by the guest");
    }
    assert!(!srv.server.services.plugin_commands.iter().any(|c| c == "rotate" || c == "set"), "a bare builder root was declared");
    assert!(srv.server.services.commands.root_of("rotate").is_some(), "vanilla /rotate is no longer a builtin");

    let mut c = staff(&mut srv, "Roter");
    // `rotate 90` on the wire is the typed `/rotate 90`: vanilla's command, never the guest's.
    let vanilla = replies(&mut srv, &mut c, "rotate 90");
    assert!(
        vanilla.iter().all(|t| !t.contains("Rotated the clipboard") && !t.contains("Usage: //rotate")),
        "vanilla /rotate reached the guest: {vanilla:?}"
    );
    // A bare `set` (typed `/set`) is not a root: no builder reply.
    let bare = replies(&mut srv, &mut c, "set stone");
    assert!(
        bare.iter().all(|t| !t.contains("Setting") && !t.contains("Set both positions")),
        "/set without its slash reached the guest: {bare:?}"
    );
    // `//rotate` alone is the guest's usage line; after a copy, `//rotate 90` rotates the clipboard.
    assert!(replies(&mut srv, &mut c, "/rotate").iter().any(|t| t.contains("Usage: //rotate <90|180|270>")));
    let (min, max) = ((20, 202, 20), (23, 204, 22));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/pos1").contains("First position set"));
    assert!(at(&mut srv, &mut c, max.0, max.1, max.2, "/pos2").contains("Second position set"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/copy").contains("Copying"));
    drain(&mut srv, &mut c);
    assert!(replies(&mut srv, &mut c, "/rotate 90").iter().any(|t| t.contains("Rotated the clipboard by 90°.")));
}

/// The wand in Creative mode: a left click on a block with the wooden axe is position 1, a right click
/// position 2. Both clicks are cancelled, so the block the left click hit is left whole.
#[test]
fn the_wand_sets_both_positions_and_leaves_the_block() {
    let Some(mut srv) = boot() else { return };
    let mut c = staff(&mut srv, "Wander");
    srv.cmd("gamemode creative Wander");
    c.sync(&mut srv, 2);
    srv.give("Wander", "wooden_axe", 1);
    c.hold(&mut srv, "wooden_axe");
    let (p1, p2) = (BlockPos::new(20, 202, 20), BlockPos::new(23, 204, 22));
    let before = state_at(&srv, p1);
    c.start_dig(&mut srv, p1, 1);
    c.sync(&mut srv, 2);
    assert!(saw(&c, "First position set"), "the left click did not set position 1");
    c.place(&mut srv, p2, 1);
    c.sync(&mut srv, 2);
    assert!(saw(&c, "Second position set"), "the right click did not set position 2");
    assert_eq!(state_at(&srv, p1), before, "the wand's left click changed the block");
}

/// In Survival the wooden axe is an ordinary tool: the wand must not intercept its clicks, so a right
/// click strips a log and a left click mines the block instead of setting positions.
#[test]
fn the_wand_does_not_intercept_in_survival() {
    let Some(mut srv) = boot() else { return };
    let mut c = staff(&mut srv, "Lumberjack");
    srv.cmd("gamemode survival Lumberjack");
    c.sync(&mut srv, 2);
    srv.give("Lumberjack", "wooden_axe", 1);
    c.hold(&mut srv, "wooden_axe");

    let log = BlockPos::new(2, 200, 0);
    let oak_log = Block::from_name("minecraft:oak_log").expect("oak_log").default_state();
    srv.server.overworld_mut().world.set_block(log, oak_log);
    c.place(&mut srv, log, 1);
    c.sync(&mut srv, 4);
    assert_eq!(
        state_at(&srv, log).block().name(),
        "minecraft:stripped_oak_log",
        "the survival wood axe right click was intercepted"
    );
    assert!(!saw(&c, "Second position set"), "the survival right click set position 2");

    let tree = BlockPos::new(4, 200, 0);
    let tree_log = Block::from_name("minecraft:oak_log").expect("oak_log").default_state();
    srv.server.overworld_mut().world.set_block(tree, tree_log);
    c.dig(&mut srv, tree, 1);
    assert_eq!(
        state_at(&srv, tree).block().name(),
        "minecraft:air",
        "the survival wood axe left click was intercepted"
    );
    assert!(!saw(&c, "First position set"), "the survival left click set position 1");
}

/// Audit BMC-09c end to end: a paste whose target reaches past the horizontal
/// world bound (vanilla `Level.isInWorldBoundsHorizontal`,
/// `Level`) is rejected with an error the
/// player sees, instead of writing unpinned through the wrapped target box.
/// Before the fix the submit wrapped `at + clip.offset`/the far corner in i32,
/// so `chunks()` pinned an inverted or wrong range and the job ran with 0 pins.
#[test]
fn paste_past_the_world_edge_is_rejected() {
    let Some(mut srv) = boot() else { return };
    let mut c = staff(&mut srv, "Edger");

    // Copy a small box; the player copies from inside it, so the clipboard
    // offset keeps cell (0,0,0) near the paste position.
    let (min, max) = ((20, 202, 20), (23, 204, 22));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/pos1").contains("First position set"));
    assert!(at(&mut srv, &mut c, max.0, max.1, max.2, "/pos2").contains("Second position set"));
    assert!(at(&mut srv, &mut c, min.0, min.1, min.2, "/copy").contains("Copying"));
    drain(&mut srv, &mut c);

    // Paste standing at x = 29,999,999: even a zero-offset paste reaches past
    // +30,000,000, so the host must refuse it. The rejection is the guest's
    // command error, sent to the player.
    let sent = c.chat.len();
    let tp = format!("tp {} 29999999.5 202.0 40.5", c.name);
    c.command(&mut srv, &tp);
    c.sync(&mut srv, 2);
    c.command(&mut srv, "/paste");
    c.sync(&mut srv, 3);
    let lines: Vec<String> = c.chat.iter().skip(sent).filter(|(who, _)| who == "*server*").map(|(_, t)| t.clone()).collect();
    assert!(
        lines.iter().any(|t| t.contains("outside")),
        "the paste must be rejected as outside the world: {lines:?}"
    );
    assert!(
        !lines.iter().any(|t| t.starts_with("Pasting")),
        "the paste was accepted: {lines:?}"
    );
    assert!(srv.server.services.region_jobs.is_idle(), "no paste job may queue");
}
