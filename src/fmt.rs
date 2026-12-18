//! Clean-room MC 26.4 JSON text component formatter for `beichen-builder`.
//!
//! Uses a light-purple / dark-purple / gray / white palette for region editing
//! replies, red for errors, and yellow for warnings and usage hints. Unknown
//! `<...>` placeholders (such as `<pattern>`, `<radius>`, `<amount|vert>`,
//! `<r>`, `<rx>,<ry>,<rz>`) are preserved verbatim.

use serde_json::{Value, json};

fn mm_color(tag: &str) -> Option<&'static str> {
    match tag {
        "light_purple" => Some("light_purple"),
        "dark_purple" => Some("dark_purple"),
        "gray" => Some("gray"),
        "dark_gray" => Some("dark_gray"),
        "white" => Some("white"),
        "red" => Some("red"),
        "yellow" => Some("yellow"),
        "green" => Some("green"),
        "aqua" => Some("aqua"),
        "gold" => Some("gold"),
        _ => None,
    }
}

/// Render a lightweight tagged message into a prefixed MC 26.4 JSON component.
pub fn to_json(input: &str) -> String {
    let mut parts: Vec<Value> = Vec::with_capacity(8);
    parts.push(json!({ "text": "[", "color": "dark_gray" }));
    parts.push(json!({ "text": "Builder", "color": "light_purple" }));
    parts.push(json!({ "text": "] ", "color": "dark_gray" }));

    let mut stack: Vec<&'static str> = Vec::new();
    let mut buf = String::with_capacity(input.len());
    let mut rest = input;

    let flush = |buf: &mut String, stack: &[&'static str], parts: &mut Vec<Value>| {
        if buf.is_empty() {
            return;
        }
        let text = std::mem::take(buf);
        let color = stack.last().copied().unwrap_or("light_purple");
        parts.push(json!({ "text": text, "color": color }));
    };

    while let Some(lt) = rest.find('<') {
        buf.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            buf.push('<');
            buf.push_str(after_lt);
            rest = "";
            break;
        };
        let tag = &after_lt[..gt];
        let next = &after_lt[gt + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            if let Some(color) = mm_color(name)
                && let Some(pos) = stack.iter().rposition(|&c| c == color)
            {
                flush(&mut buf, &stack, &mut parts);
                stack.truncate(pos);
                rest = next;
                continue;
            }
            if name == "reset" {
                flush(&mut buf, &stack, &mut parts);
                stack.clear();
                rest = next;
                continue;
            }
        } else if let Some(color) = mm_color(tag) {
            flush(&mut buf, &stack, &mut parts);
            stack.push(color);
            rest = next;
            continue;
        }
        // Keep unknown `<arg>` placeholders verbatim.
        buf.push('<');
        buf.push_str(tag);
        buf.push('>');
        rest = next;
    }
    buf.push_str(rest);
    flush(&mut buf, &stack, &mut parts);

    json!({ "text": "", "extra": parts }).to_string()
}

/// Format an error or `Usage: ...` string returned by any builder command/helper.
pub fn error_to_json(message: &str) -> String {
    if let Some(rest) = message.strip_prefix("Usage: ") {
        let mut parts: Vec<Value> = Vec::with_capacity(8);
        parts.push(json!({ "text": "[", "color": "dark_gray" }));
        parts.push(json!({ "text": "Builder", "color": "light_purple" }));
        parts.push(json!({ "text": "] ", "color": "dark_gray" }));
        parts.push(json!({ "text": "Usage: ", "color": "yellow" }));
        match rest.split_once(' ') {
            Some((cmd, args)) => {
                parts.push(json!({ "text": cmd, "color": "light_purple" }));
                parts.push(json!({ "text": " ", "color": "gray" }));
                parts.push(json!({ "text": args, "color": "white" }));
            }
            None => {
                parts.push(json!({ "text": rest, "color": "light_purple" }));
            }
        }
        return json!({ "text": "", "extra": parts }).to_string();
    }
    let mut parts: Vec<Value> = Vec::with_capacity(4);
    parts.push(json!({ "text": "[", "color": "dark_gray" }));
    parts.push(json!({ "text": "Builder", "color": "light_purple" }));
    parts.push(json!({ "text": "] ", "color": "dark_gray" }));
    parts.push(json!({ "text": message, "color": "red" }));
    json!({ "text": "", "extra": parts }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unknown_arg_placeholders_and_styles_prefix() {
        let usage = error_to_json("Usage: //expand <amount|vert> [reverse] [direction]");
        assert!(usage.contains("<amount|vert>"), "placeholder lost in {usage}");
        assert!(usage.contains("\"yellow\""), "expected yellow Usage label in {usage}");
        assert!(usage.contains("\"light_purple\""), "expected light_purple command/prefix in {usage}");

        let err = error_to_json("Radius must be '<r>' or '<rx>,<ry>,<rz>'.");
        assert!(err.contains("<r>"), "placeholder lost in {err}");
        assert!(err.contains("<rx>,<ry>,<rz>"), "placeholder lost in {err}");
        assert!(err.contains("\"red\""), "expected red error in {err}");

        let info = to_json("<gray>Set:</gray> <white>10</white> <gray>block(s).</gray>");
        assert!(info.contains("\"light_purple\""), "expected prefix in {info}");
        assert!(info.contains("\"gray\""), "expected gray detail in {info}");
        assert!(info.contains("\"white\""), "expected white count in {info}");
    }

    #[test]
    fn nested_color_stack_restores_outer_color() {
        let rendered = to_json("<yellow>Cancelled. <gray>Set: <white>5</white> block(s).</gray></yellow>");
        let v: Value = serde_json::from_str(&rendered).unwrap();
        let extra = v["extra"].as_array().unwrap();
        let five = extra.iter().find(|p| p["text"] == "5").unwrap();
        assert_eq!(five["color"], "white");
        let tail = extra.iter().find(|p| p["text"] == " block(s).").unwrap();
        assert_eq!(tail["color"], "gray");
    }
}
