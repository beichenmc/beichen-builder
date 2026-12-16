//! Pattern and mask syntax, parsed into the weighted states and
//! mask entries the host's `region-jobs` queue takes. The host checks each
//! block state (`minecraft:stone`, `oak_log[axis=x]`), so this only splits
//! the text.

use crate::bindings::beichenmc::plugin::region_jobs::WeightedState;

/// Split a comma-separated pattern or mask list while keeping commas inside
/// block-state brackets (`oak_stairs[facing=north,half=top]`) intact.
fn split_entries(text: &str) -> Result<Vec<&str>, String> {
    let mut entries = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                if depth == 0 {
                    return Err("Unmatched ']' in block state".into());
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                entries.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("Unclosed '[' in block state".into());
    }
    entries.push(&text[start..]);
    Ok(entries)
}

/// `60%stone,40%andesite` as weighted states, in input order. A token without
/// `%` has weight 1; weights need not sum to 100.
pub fn parse(text: &str) -> Result<Vec<WeightedState>, String> {
    let mut out = Vec::new();
    for token in split_entries(text)? {
        let (weight, state) = match token.split_once('%') {
            Some((w, body)) if !w.contains('[') => {
                let weight: f64 = w.parse().map_err(|_| format!("Bad weight '{w}' in pattern"))?;
                (weight, body)
            }
            _ => (1.0, token),
        };
        if !weight.is_finite() || weight <= 0.0 {
            return Err(format!("Weight must be positive in '{token}'"));
        }
        if state.is_empty() {
            return Err("Empty pattern entry".into());
        }
        out.push(WeightedState { weight, state: state.to_string() });
    }
    Ok(out)
}

/// `stone,oak_log[axis=x]` as mask entries. Each entry is a block state; the
/// host matches the block type and the listed properties.
pub fn parse_mask(text: &str) -> Result<Vec<String>, String> {
    let entries: Vec<String> = split_entries(text)?.into_iter().map(str::to_string).collect();
    if entries.iter().any(String::is_empty) {
        return Err("Empty mask entry".into());
    }
    Ok(entries)
}

/// Parsed pattern: either a weighted list of block states or `#clipboard`
/// (tiling the player's current clipboard across target coordinates).
#[derive(Clone, Debug)]
pub enum Pattern {
    Weighted(Vec<WeightedState>),
    Clipboard,
}

/// Parse a full pattern (`stone`, `60%stone,40%andesite`, or `#clipboard`).
pub fn parse_pattern(text: &str) -> Result<Pattern, String> {
    if text.eq_ignore_ascii_case("#clipboard") {
        return Ok(Pattern::Clipboard);
    }
    Ok(Pattern::Weighted(parse(text)?))
}

/// Guest-evaluated mask supporting an optional leading `!` negation
/// (e.g. `stone,dirt` or `!air`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestMask {
    pub negated: bool,
    pub entries: Vec<String>,
}

/// Parse a guest-evaluated mask (`!air`, `stone,oak_log[axis=x]`).
pub fn parse_guest_mask(text: &str) -> Result<GuestMask, String> {
    let (negated, body) = match text.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let entries = parse_mask(body)?;
    Ok(GuestMask { negated, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_and_weighted_patterns() {
        let single = parse("stone").unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].weight, 1.0);
        assert_eq!(single[0].state, "stone");

        let weighted = parse("60%stone,40%andesite").unwrap();
        assert_eq!(weighted.len(), 2);
        assert_eq!(weighted[0].weight, 60.0);
        assert_eq!(weighted[0].state, "stone");
        assert_eq!(weighted[1].weight, 40.0);
        assert_eq!(weighted[1].state, "andesite");

        let mixed = parse("12.5%minecraft:oak_planks,dirt").unwrap();
        assert_eq!(mixed.len(), 2);
        assert_eq!(mixed[0].weight, 12.5);
        assert_eq!(mixed[0].state, "minecraft:oak_planks");
        assert_eq!(mixed[1].weight, 1.0);
        assert_eq!(mixed[1].state, "dirt");
    }

    #[test]
    fn parse_preserves_commas_inside_block_state_properties() {
        let one = parse("oak_stairs[facing=north,half=top]").unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].weight, 1.0);
        assert_eq!(one[0].state, "oak_stairs[facing=north,half=top]");

        let two = parse("60%oak_stairs[facing=north,half=top],40%cobblestone_stairs[facing=south,half=bottom]").unwrap();
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].weight, 60.0);
        assert_eq!(two[0].state, "oak_stairs[facing=north,half=top]");
        assert_eq!(two[1].weight, 40.0);
        assert_eq!(two[1].state, "cobblestone_stairs[facing=south,half=bottom]");
    }

    #[test]
    fn parse_rejects_invalid_patterns() {
        assert!(parse("").is_err());
        assert!(parse("stone,").is_err());
        assert!(parse(",stone").is_err());
        assert!(parse("stone,,dirt").is_err());
        assert!(parse("0%stone").is_err());
        assert!(parse("-5%stone").is_err());
        assert!(parse("NaN%stone").is_err());
        assert!(parse("inf%stone").is_err());
        assert!(parse("abc%stone").is_err());
        assert!(parse("50%").is_err());
        assert!(parse("oak_stairs[facing=north").is_err());
        assert!(parse("oak_stairs]facing=north[").is_err());
    }

    #[test]
    fn parse_mask_handles_properties_and_errors() {
        let mask = parse_mask("oak_stairs[facing=north,half=top],stone_slab[type=top,waterlogged=false]").unwrap();
        assert_eq!(
            mask,
            vec![
                "oak_stairs[facing=north,half=top]".to_string(),
                "stone_slab[type=top,waterlogged=false]".to_string(),
            ]
        );
        assert!(parse_mask("").is_err());
        assert!(parse_mask("stone,").is_err());
        assert!(parse_mask("oak_log[axis=x").is_err());
        assert!(parse_mask("oak_log]axis=x").is_err());

        let pos = parse_guest_mask("stone,dirt").unwrap();
        assert!(!pos.negated);
        assert_eq!(pos.entries, vec!["stone", "dirt"]);

        let neg = parse_guest_mask("!air,cave_air").unwrap();
        assert!(neg.negated);
        assert_eq!(neg.entries, vec!["air", "cave_air"]);

        assert!(parse_guest_mask("!").is_err());
    }

    #[test]
    fn parse_pattern_supports_clipboard_and_weighted() {
        assert!(matches!(parse_pattern("#clipboard").unwrap(), Pattern::Clipboard));
        assert!(matches!(parse_pattern("#CLIPBOARD").unwrap(), Pattern::Clipboard));
        match parse_pattern("70%stone,30%dirt").unwrap() {
            Pattern::Weighted(ws) => {
                assert_eq!(ws.len(), 2);
                assert_eq!(ws[0].state, "stone");
            }
            Pattern::Clipboard => panic!("expected weighted pattern"),
        }
        assert!(parse_pattern("").is_err());
    }
}
