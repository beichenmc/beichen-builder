//! Pattern and mask syntax, parsed into the weighted states and
//! mask entries the host's `region-jobs` queue takes. The host checks each
//! block state (`minecraft:stone`, `oak_log[axis=x]`), so this only splits
//! the text.

use crate::bindings::beichenmc::plugin::region_jobs::WeightedState;

/// `60%stone,40%andesite` as weighted states, in input order. A token without
/// `%` has weight 1; weights need not sum to 100.
pub fn parse(text: &str) -> Result<Vec<WeightedState>, String> {
    let mut out = Vec::new();
    for token in text.split(',') {
        let (weight, state) = match token.split_once('%') {
            Some((w, body)) => {
                let weight: f64 = w.parse().map_err(|_| format!("Bad weight '{w}' in pattern"))?;
                (weight, body)
            }
            None => (1.0, token),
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
    let entries: Vec<String> = text.split(',').map(str::to_string).collect();
    if entries.iter().any(String::is_empty) {
        return Err("Empty mask entry".into());
    }
    Ok(entries)
}
