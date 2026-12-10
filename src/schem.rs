//! Sponge schematics (`.schem`): gzip NBT with a `Schematic` compound inside an
//! unnamed root (Schematic-Specification `schematic-3.md`, `schematic-2.md`).
//!
//! - Read: versions 2 and 3. v3 keeps the block data under `Blocks` (`Palette`,
//!   `Data`, `BlockEntities`); v2 keeps `Palette`, `BlockData` and
//!   `BlockEntities` at the top of `Schematic`, with flat block-entity fields.
//! - Write: v3 only. Deterministic: palette indices follow the clipboard's
//!   palette order, which the host builds in first-use order, and every compound
//!   keeps insertion order. So `save → load → save` produces the same bytes.
//!
//! `Data` is an array of varints that index the palette. Cell `(x, y, z)` is at
//! `x + z*Width + y*Width*Length`. The host hands over the clipboard in the same
//! shape (`region-jobs.clipboard-volume`), so this module never sees a block
//! registry: palette keys go to the host as they are.

use std::collections::HashMap;

use mc_nbt::{Accounter, Compound, List, Tag};

use crate::bindings::beichenmc::plugin::region_jobs::ClipboardVolume;
use crate::bindings::beichenmc::plugin::types::BlockPos;

/// Filename extension for Sponge schematics.
const EXTENSION: &str = "schem";

/// Minecraft 26.4 GA world/save data version (`DataVersion` tag in Sponge v3 schematics).
const DATA_VERSION: i32 = 5136;

/// The data-file directory the schematics live in (`storage` paths are
/// relative to the plugin's data directory).
pub const DIR: &str = "schematics";

/// Largest inflated (uncompressed) NBT a schematic may hold. Fixed, not derived
/// from `max_blocks`: a v3 cell is at most a 5-byte varint, so 4,000,000 blocks
/// need about 20 MB of data, and the palette and block entities take the rest.
pub const MAX_INFLATED_BYTES: u64 = 256 * 1024 * 1024;

/// The data-file path of schematic `name`: `schematics/<name>.schem`. The name is
/// `[A-Za-z0-9_-]` up to 64 characters, so it cannot leave the directory.
pub fn path_for(name: &str) -> Result<String, String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !ok {
        return Err(format!("Invalid schematic name '{name}' (use letters, digits, '_' and '-')."));
    }
    Ok(format!("{DIR}/{name}.{EXTENSION}"))
}

/// Sorted schematic names among `files` (the `list-files` answer), without the
/// directory and the extension.
pub fn names(files: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = files
        .iter()
        .filter_map(|f| f.rsplit('/').next()?.strip_suffix(".schem").map(str::to_string))
        .collect();
    names.sort();
    names
}

fn push_varint(out: &mut Vec<i8>, mut v: u32) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b as i8);
            return;
        }
        out.push((b | 0x80) as i8);
    }
}

/// Encode a clipboard as a gzip Sponge v3 document.
pub fn encode(clip: &ClipboardVolume) -> Result<Vec<u8>, String> {
    let mut palette = Compound::new();
    for (i, key) in clip.palette.iter().enumerate() {
        palette.insert(key.as_str(), Tag::Int(i as i32));
    }
    let mut data: Vec<i8> = Vec::with_capacity(clip.cells.len());
    for &index in &clip.cells {
        push_varint(&mut data, u32::from(index));
    }

    let mut blocks = Compound::new();
    blocks.insert("Palette", Tag::Compound(palette));
    blocks.insert("Data", Tag::ByteArray(data));
    if !clip.block_entities.is_empty() {
        let mut list = List::new();
        for (pos, bytes) in &clip.block_entities {
            let (_, tag) = mc_nbt::binary::read_named(bytes).map_err(|e| format!("block entity NBT: {e}"))?;
            let Some(id) = tag.get_str("id") else { continue };
            let mut data = tag.clone();
            data.remove("id");
            let mut entry = Compound::new();
            entry.insert("Pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
            entry.insert("Id", Tag::String(id.to_string()));
            entry.insert("Data", Tag::Compound(data));
            list.push(Tag::Compound(entry));
        }
        blocks.insert("BlockEntities", Tag::List(list));
    }

    let mut schem = Compound::new();
    schem.insert("Version", Tag::Int(3));
    schem.insert("DataVersion", Tag::Int(DATA_VERSION));
    schem.insert(
        "Width",
        Tag::Short(i16::try_from(clip.width).map_err(|_| "Width too large".to_string())?),
    );
    schem.insert(
        "Height",
        Tag::Short(i16::try_from(clip.height).map_err(|_| "Height too large".to_string())?),
    );
    schem.insert(
        "Length",
        Tag::Short(i16::try_from(clip.length).map_err(|_| "Length too large".to_string())?),
    );
    schem.insert("Offset", Tag::IntArray(vec![clip.offset.x, clip.offset.y, clip.offset.z]));
    schem.insert("Blocks", Tag::Compound(blocks));

    let mut root = Compound::new();
    root.insert("Schematic", Tag::Compound(schem));
    mc_nbt::write_gzip_named("", &root).map_err(|e| format!("encoding schematic: {e}"))
}

fn int_of(c: &Compound, key: &str) -> Result<i64, String> {
    match c.get(key) {
        Some(Tag::Int(v)) => Ok(i64::from(*v)),
        Some(Tag::Short(v)) => Ok(i64::from(*v)),
        Some(Tag::Byte(v)) => Ok(i64::from(*v)),
        Some(Tag::Long(v)) => Ok(*v),
        _ => Err(format!("schematic is missing integer '{key}'")),
    }
}

fn ints3(c: &Compound, key: &str) -> Result<[i32; 3], String> {
    match c.get(key) {
        Some(Tag::IntArray(v)) if v.len() == 3 => Ok([v[0], v[1], v[2]]),
        _ => Err(format!("schematic '{key}' must be an int[3]")),
    }
}

/// Decode a gzip Sponge v2 or v3 document. `max_volume` caps the block count
/// (`max_blocks`): a header past it is refused before any block is allocated.
/// The inflated NBT is capped at [`MAX_INFLATED_BYTES`].
pub fn decode(bytes: &[u8], max_volume: u64) -> Result<ClipboardVolume, String> {
    let mut acc = Accounter::new(MAX_INFLATED_BYTES);
    let (_, root) = mc_nbt::binary::read_gzip_named_with(bytes, &mut acc)
        .map_err(|e| format!("reading schematic: {e}"))?;
    let schem = match root.get_compound("Schematic") {
        Some(s) => s,
        None => &root,
    };
    let version = int_of(schem, "Version")?;
    let dim = |key: &str| -> Result<i32, String> {
        let v = int_of(schem, key)?;
        i32::try_from(v).map_err(|_| format!("schematic '{key}' is out of range: {v}"))
    };
    let (w, h, l) = (dim("Width")?, dim("Height")?, dim("Length")?);
    if w <= 0 || h <= 0 || l <= 0 {
        return Err("schematic has an empty volume".into());
    }
    // Checked in u64: three positive i32 dimensions can multiply past u64::MAX.
    let volume = [w, h, l]
        .into_iter()
        .try_fold(1u64, |acc, d| acc.checked_mul(u64::try_from(d).ok()?))
        .ok_or_else(|| format!("schematic {w}x{h}x{l} overflows the block count"))?;
    if volume > max_volume {
        return Err(format!("schematic is {w}x{h}x{l} = {volume} blocks (max {max_volume})."));
    }
    let offset = if schem.contains_key("Offset") { ints3(schem, "Offset")? } else { [0, 0, 0] };

    // Where the palette, the varint data and the block entities live.
    let (palette, data, entities): (&Compound, &[i8], Option<&List>) = match version {
        3 => {
            let blocks = schem.get_compound("Blocks").ok_or("schematic v3 is missing 'Blocks'")?;
            let palette = blocks.get_compound("Palette").ok_or("schematic v3 is missing 'Palette'")?;
            let data = match blocks.get("Data") {
                Some(Tag::ByteArray(v)) => v.as_slice(),
                _ => return Err("schematic v3 is missing 'Data'".into()),
            };
            (palette, data, blocks.get_list("BlockEntities"))
        }
        2 => {
            let palette = schem.get_compound("Palette").ok_or("schematic v2 is missing 'Palette'")?;
            let data = match schem.get("BlockData") {
                Some(Tag::ByteArray(v)) => v.as_slice(),
                _ => return Err("schematic v2 is missing 'BlockData'".into()),
            };
            let entities = schem.get_list("BlockEntities").or_else(|| schem.get_list("TileEntities"));
            (palette, data, entities)
        }
        other => return Err(format!("unsupported schematic version {other}")),
    };

    // The file's palette indices map to the output palette in its order.
    let mut out_palette: Vec<String> = Vec::new();
    let mut by_index: HashMap<u32, u16> = HashMap::new();
    for (key, tag) in palette.iter() {
        let Tag::Int(idx) = tag else { return Err(format!("palette entry '{key}' is not an int")) };
        let index = u32::try_from(*idx).map_err(|_| format!("palette entry '{key}' has a negative index {idx}"))?;
        let out = u16::try_from(out_palette.len()).map_err(|_| "palette has more than 65536 states".to_string())?;
        out_palette.push(key.to_string());
        by_index.insert(index, out);
    }

    // Every cell takes at least one varint byte, so a volume past the data cannot decode: refuse before the allocation.
    let volume = usize::try_from(volume)
        .ok()
        .filter(|v| *v <= data.len())
        .ok_or("schematic block data is truncated")?;
    let mut cells: Vec<u16> = Vec::with_capacity(volume);
    let mut pos = 0usize;
    while cells.len() < volume {
        let mut value: u32 = 0;
        let mut shift = 0u32;
        loop {
            let Some(&b) = data.get(pos) else {
                return Err("schematic block data is truncated".into());
            };
            pos += 1;
            if shift == 28 && (b as u8 & 0xf0) != 0 {
                return Err("schematic block data has an oversized varint".into());
            }
            value |= u32::from(b as u8 & 0x7f) << shift;
            if b as u8 & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        let index = *by_index
            .get(&value)
            .ok_or_else(|| format!("schematic references unknown palette index {value}"))?;
        cells.push(index);
    }

    let mut block_entities = Vec::new();
    if let Some(list) = entities {
        for entry in list.iter() {
            let Tag::Compound(c) = entry else { return Err("block entity is not a compound".into()) };
            let p = ints3(c, "Pos")?;
            let id = c.get_str("Id").ok_or("block entity is missing 'Id'")?;
            let mut tag = Compound::new();
            tag.insert("id", Tag::String(id.to_string()));
            if version == 3 {
                if let Some(Tag::Compound(extra)) = c.get("Data") {
                    for (k, v) in extra.iter() {
                        tag.insert(k, v.clone());
                    }
                }
            } else {
                for (k, v) in c.iter() {
                    if k != "Pos" && k != "Id" {
                        tag.insert(k, v.clone());
                    }
                }
            }
            let mut bytes = Vec::new();
            mc_nbt::binary::write_named("", &tag, &mut bytes).map_err(|e| format!("block entity NBT: {e}"))?;
            block_entities.push((BlockPos { x: p[0], y: p[1], z: p[2] }, bytes));
        }
    }

    Ok(ClipboardVolume {
        width: w,
        height: h,
        length: l,
        offset: BlockPos { x: offset[0], y: offset[1], z: offset[2] },
        palette: out_palette,
        cells,
        block_entities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_for_validates_names() {
        assert_eq!(path_for("house_01-a").unwrap(), "schematics/house_01-a.schem");
        assert_eq!(path_for(&"a".repeat(64)).unwrap(), format!("schematics/{}.schem", "a".repeat(64)));
        assert!(path_for("").is_err());
        assert!(path_for(&"a".repeat(65)).is_err());
        assert!(path_for("../escape").is_err());
        assert!(path_for("sub/name").is_err());
        assert!(path_for("sub\\name").is_err());
        assert!(path_for("house.schem").is_err());
        assert!(path_for("my house").is_err());
    }

    #[test]
    fn names_filters_and_sorts() {
        let files = vec![
            "schematics/beta.schem".to_string(),
            "schematics/readme.txt".to_string(),
            "alpha.schem".to_string(),
            "schematics/gamma.schem".to_string(),
        ];
        assert_eq!(names(files), vec!["alpha", "beta", "gamma"]);
    }

    #[test]
    fn v3_encode_decode_roundtrip_is_deterministic() {
        // Use >128 palette entries to exercise multi-byte varint encoding/decoding.
        let palette: Vec<String> = (0..140).map(|i| format!("minecraft:stone_{i}")).collect();
        let cells: Vec<u16> = (0..140).map(|i| i as u16).collect();
        let mut be = Compound::new();
        be.insert("id", Tag::String("minecraft:sign".into()));
        be.insert("is_waxed", Tag::Byte(1));
        let mut be_bytes = Vec::new();
        mc_nbt::binary::write_named("", &be, &mut be_bytes).unwrap();

        let clip = ClipboardVolume {
            width: 7,
            height: 4,
            length: 5,
            offset: BlockPos { x: -2, y: 0, z: 3 },
            palette,
            cells,
            block_entities: vec![(BlockPos { x: 1, y: 2, z: 3 }, be_bytes)],
        };

        let bytes1 = encode(&clip).unwrap();
        let decoded = decode(&bytes1, 1000).unwrap();
        assert_eq!(decoded.width, clip.width);
        assert_eq!(decoded.height, clip.height);
        assert_eq!(decoded.length, clip.length);
        assert_eq!(decoded.offset.x, clip.offset.x);
        assert_eq!(decoded.offset.y, clip.offset.y);
        assert_eq!(decoded.offset.z, clip.offset.z);
        assert_eq!(decoded.palette, clip.palette);
        assert_eq!(decoded.cells, clip.cells);
        assert_eq!(decoded.block_entities.len(), 1);
        assert_eq!(decoded.block_entities[0].0.x, 1);
        assert_eq!(decoded.block_entities[0].0.y, 2);
        assert_eq!(decoded.block_entities[0].0.z, 3);

        let bytes2 = encode(&decoded).unwrap();
        assert_eq!(bytes1, bytes2, "save -> load -> save must be byte-identical");
    }

    #[test]
    fn decodes_sponge_v2_with_tile_entities() {
        let mut palette = Compound::new();
        palette.insert("minecraft:air", Tag::Int(0));
        palette.insert("minecraft:chest[facing=north]", Tag::Int(1));

        let mut te = Compound::new();
        te.insert("Pos", Tag::IntArray(vec![1, 0, 0]));
        te.insert("Id", Tag::String("minecraft:chest".into()));
        te.insert("CustomName", Tag::String("Loot".into()));
        let mut tes = List::new();
        tes.push(Tag::Compound(te));

        let mut root = Compound::new();
        root.insert("Version", Tag::Int(2));
        root.insert("Width", Tag::Short(2));
        root.insert("Height", Tag::Short(1));
        root.insert("Length", Tag::Short(1));
        root.insert("Palette", Tag::Compound(palette));
        root.insert("BlockData", Tag::ByteArray(vec![0, 1]));
        root.insert("TileEntities", Tag::List(tes));

        let gz = mc_nbt::write_gzip_named("Schematic", &root).unwrap();
        let decoded = decode(&gz, 100).unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.length, 1);
        assert_eq!(decoded.cells, vec![0, 1]);
        assert_eq!(decoded.block_entities.len(), 1);
        let (_, tag) = mc_nbt::binary::read_named(&decoded.block_entities[0].1).unwrap();
        assert_eq!(tag.get_str("id"), Some("minecraft:chest"));
        assert_eq!(tag.get_str("CustomName"), Some("Loot"));
    }

    #[test]
    fn decode_rejects_malformed_or_oversized_schematics() {
        // Volume over max_volume.
        let clip = ClipboardVolume {
            width: 4,
            height: 4,
            length: 4,
            offset: BlockPos { x: 0, y: 0, z: 0 },
            palette: vec!["minecraft:stone".into()],
            cells: vec![0; 64],
            block_entities: Vec::new(),
        };
        let gz = encode(&clip).unwrap();
        assert!(decode(&gz, 63).unwrap_err().contains("max 63"));

        // Oversized 5-byte varint (> u32::MAX).
        let mut palette = Compound::new();
        palette.insert("minecraft:stone", Tag::Int(0));
        let mut blocks = Compound::new();
        blocks.insert("Palette", Tag::Compound(palette));
        blocks.insert("Data", Tag::ByteArray(vec![-128, -128, -128, -128, 0x10]));
        let mut schem = Compound::new();
        schem.insert("Version", Tag::Int(3));
        schem.insert("Width", Tag::Short(1));
        schem.insert("Height", Tag::Short(1));
        schem.insert("Length", Tag::Short(1));
        schem.insert("Blocks", Tag::Compound(blocks));
        let mut root = Compound::new();
        root.insert("Schematic", Tag::Compound(schem));
        let bad_varint = mc_nbt::write_gzip_named("", &root).unwrap();
        assert!(decode(&bad_varint, 10).unwrap_err().contains("oversized varint"));

        // Truncated block data.
        let mut blocks2 = Compound::new();
        let mut palette2 = Compound::new();
        palette2.insert("minecraft:stone", Tag::Int(0));
        blocks2.insert("Palette", Tag::Compound(palette2));
        blocks2.insert("Data", Tag::ByteArray(vec![0]));
        let mut schem2 = Compound::new();
        schem2.insert("Version", Tag::Int(3));
        schem2.insert("Width", Tag::Short(2));
        schem2.insert("Height", Tag::Short(1));
        schem2.insert("Length", Tag::Short(1));
        schem2.insert("Blocks", Tag::Compound(blocks2));
        let mut root2 = Compound::new();
        root2.insert("Schematic", Tag::Compound(schem2));
        let truncated = mc_nbt::write_gzip_named("", &root2).unwrap();
        assert!(decode(&truncated, 10).unwrap_err().contains("truncated"));
    }
}
