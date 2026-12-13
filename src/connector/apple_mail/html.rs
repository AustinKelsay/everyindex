//! Text only. Links and remote resources are never resolved.
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = name.strip_prefix('#')?;
            let value = if let Some(hex) = number.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                number.parse().ok()?
            };
            char::from_u32(value)?
        }
    })
}

pub(super) fn text(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while !rest.is_empty() {
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.split_once("-->").map_or("", |(_, tail)| tail);
        } else if rest.starts_with('<')
            && let Some((tag, tail)) = rest[1..].split_once('>')
        {
            let name = tag
                .trim_start_matches('/')
                .split([' ', '\t', '\r', '\n', '/'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            rest = tail;
            if matches!(name.as_str(), "script" | "style") {
                let end = format!("</{name}");
                rest = rest
                    .as_bytes()
                    .windows(end.len())
                    .position(|w| w.eq_ignore_ascii_case(end.as_bytes()))
                    .and_then(|pos| rest[pos..].split_once('>'))
                    .map_or("", |(_, tail)| tail);
            }
            if !matches!(
                name.as_str(),
                "b" | "i" | "strong" | "em" | "a" | "span" | "u" | "font"
            ) {
                out.push(' ');
            }
        } else if let Some(after) = rest.strip_prefix('&')
            && let Some(end) = after.find(|c: char| !c.is_ascii_alphanumeric() && c != '#')
            && after.as_bytes()[end] == b';'
            && let Some(ch) = entity(&after[..end])
        {
            out.push(ch);
            rest = &after[end + 1..];
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
