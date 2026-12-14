//! Metadata from the same bounded UTF-8 text as the plain-text Interpretation.

use super::{Interpretation, InterpretationKind};
use crate::connector::{ItemMediaKind, ScannedItem};
use std::collections::HashSet;
use std::path::Path;

pub(crate) fn eligible(item: &ScannedItem) -> bool {
    !item.cloud_only
        && item.media_kind == ItemMediaKind::Text
        && Path::new(&item.relative_path)
            .extension()
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
            })
}

pub(crate) const NAME: &str = "markdown";

pub(crate) fn version() -> &'static str {
    "1"
}

/// Keep field boundaries in Peek without introducing synthetic words into FTS:
/// title/heading, alias, tag and link use #, =, #tag and [[...]] respectively.
pub(crate) fn extract(text: &str) -> Option<Interpretation> {
    let mut lines = Vec::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let body = frontmatter(text, &mut lines)?;
    body_metadata(body, &mut lines);
    let mut seen = HashSet::new();
    let lines: Vec<_> = lines
        .iter()
        .filter(|line| seen.insert(line.as_str()))
        .map(String::as_str)
        .collect();
    (!lines.is_empty()).then(|| Interpretation {
        interpreter_name: NAME.into(),
        interpreter_version: version().into(),
        kind: InterpretationKind::Markdown,
        content: lines.join("\n"),
    })
}

// A flat YAML subset. No recursive values, anchors, tag resolution or execution.
// Unclosed delimiters and unsupported syntax leave the plain text intact.
fn frontmatter<'a>(text: &'a str, lines: &mut Vec<String>) -> Option<&'a str> {
    let mut input = text.split_inclusive('\n');
    let opening = input.next()?;
    if opening.trim_end() != "---" {
        return Some(text);
    }
    let mut keys = HashSet::new();
    let mut list = None;
    let mut indent = None;
    let mut body = &text[opening.len()..];
    for raw in input {
        body = &body[raw.len()..];
        let line = raw.trim();
        if matches!(raw.trim_end(), "---" | "...") {
            return Some(body);
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("- ") {
            let field = list?;
            let spaces = raw.len() - raw.trim_start_matches(' ').len();
            if field == "title"
                || raw[spaces..].starts_with('\t')
                || *indent.get_or_insert(spaces) != spaces
            {
                return None;
            }
            let (value, rest) = scalar(value, false)?;
            if !rest.is_empty() {
                return None;
            }
            push_field(lines, field, &value);
            continue;
        }
        if raw.starts_with(char::is_whitespace) {
            return None;
        }
        let (key, value) = line.split_once(':')?;
        let key = key.trim();
        if key.is_empty()
            || !keys.insert(key)
            || (!value.is_empty() && !value.starts_with(char::is_whitespace))
        {
            return None;
        }
        let value = value.trim();
        list = None;
        if value.is_empty() {
            list = Some(key);
            indent = None;
        } else if let Some(mut rest) = value.strip_prefix('[') {
            if key == "title" {
                return None;
            }
            loop {
                rest = rest.trim_start();
                if let Some(tail) = rest.strip_prefix(']') {
                    if !tail.trim().is_empty() && !tail.trim_start().starts_with('#') {
                        return None;
                    }
                    break;
                }
                let (value, tail) = scalar(rest, true)?;
                push_field(lines, key, &value);
                rest = if tail.starts_with(']') {
                    tail
                } else {
                    tail.strip_prefix(',')?
                };
            }
        } else {
            let (value, rest) = scalar(value, false)?;
            if !rest.is_empty() {
                return None;
            }
            push_field(lines, key, &value);
        }
    }
    None
}

fn push_field(lines: &mut Vec<String>, key: &str, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    match key {
        "title" => lines.push(format!("# {value}")),
        "alias" | "aliases" => lines.push(format!("= {value}")),
        "tag" | "tags" => {
            let tag = value.trim_start_matches('#');
            if !tag.is_empty() {
                lines.push(format!("#{tag}"));
            }
        }
        _ => {}
    }
}

/// Consume one string and leave the separator for the caller. A leading # is
/// intentional in vault tag lists, even when the author omitted the quotes.
fn scalar(input: &str, flow: bool) -> Option<(String, &str)> {
    let input = input.trim_start();
    let (value, rest) = if input.starts_with('"') {
        let mut stream = serde_json::Deserializer::from_str(input).into_iter::<String>();
        let value = stream.next()?.ok()?;
        (value, &input[stream.byte_offset()..])
    } else if let Some(mut tail) = input.strip_prefix('\'') {
        let mut value = String::new();
        loop {
            let (part, after) = tail.split_once('\'')?;
            value.push_str(part);
            if let Some(next) = after.strip_prefix('\'') {
                value.push('\'');
                tail = next;
            } else {
                break (value, after);
            }
        }
    } else {
        let end = if flow {
            input.find([',', ']'])?
        } else {
            input.len()
        };
        let raw = input[..end]
            .split_once(" #")
            .map_or(&input[..end], |(s, _)| s)
            .trim();
        if raw.is_empty()
            || raw.contains(['[', ']', '{', '}'])
            || raw.contains(": ")
            || raw.starts_with(['&', '*', '!', '|', '>'])
        {
            return None;
        }
        (raw.to_owned(), &input[end..])
    };
    if value.contains(['\r', '\n', '\0']) {
        return None;
    }
    let rest = rest.trim_start();
    Some((
        value,
        if !flow && rest.starts_with('#') {
            ""
        } else {
            rest
        },
    ))
}

fn body_metadata(body: &str, lines: &mut Vec<String>) {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

    let mut in_code = false;
    let mut images = 0;
    let mut heading = None;
    let mut link = None;
    for (event, span) in Parser::new_ext(body, Options::ENABLE_WIKILINKS).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => images -= 1,
            _ if in_code || images > 0 => continue,
            Event::Start(Tag::Heading { level, .. })
                if body[span.clone()].trim_start().starts_with('#') =>
            {
                heading = Some((level as usize, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, title)) = heading.take()
                    && !title.trim().is_empty()
                {
                    lines.push(format!("{} {}", "#".repeat(level), title.trim()));
                }
            }
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { has_pothole },
                dest_url,
                ..
            }) => {
                let target = dest_url.split('#').next().unwrap_or_default().trim();
                link = Some((target.to_owned(), has_pothole, String::new()));
            }
            Event::End(TagEnd::Link) => {
                if let Some((target, piped, display)) = link.take()
                    && !target.is_empty()
                {
                    if piped && !display.trim().is_empty() {
                        lines.push(format!("[[{target}|{}]]", display.trim()));
                    } else {
                        lines.push(format!("[[{target}]]"));
                    }
                }
            }
            Event::Text(text) => {
                if let Some((_, title)) = &mut heading {
                    title.push_str(&text);
                }
                if let Some((_, _, display)) = &mut link {
                    display.push_str(&text);
                } else {
                    inline_tags(body, span, lines);
                }
            }
            _ => {}
        }
    }
}

fn inline_tags(body: &str, span: std::ops::Range<usize>, lines: &mut Vec<String>) {
    for (pos, _) in body[span.clone()].match_indices('#') {
        let start = span.start + pos;
        if body[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '(' | '[' | '{' | '"' | '\''))
        {
            continue;
        }
        let tag = body[start + 1..span.end]
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '/'))
            .next()
            .unwrap_or_default();
        if tag.chars().any(char::is_alphanumeric)
            && !(matches!(tag.len(), 3 | 6) && tag.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            lines.push(format!("#{tag}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_lists_scalars_and_unicode() {
        let text = "\u{feff}---\r\ntitle: 'O''Brien: 航海'\r\naliases: [\"Café, Nord\", Port]\r\ntags:\r\n  - '#航海'\r\n  - project/lighthouse\r\n...\r\nordinary body";
        assert_eq!(
            extract(text).unwrap().content,
            "# O'Brien: 航海\n= Café, Nord\n= Port\n#航海\n#project/lighthouse"
        );
        assert_eq!(
            extract("---\nalias: Alias Name\ntag: #tax-2025\n---")
                .unwrap()
                .content,
            "= Alias Name\n#tax-2025"
        );
        assert_eq!(
            extract("---\naliases:\n- First\n- Second\ntags: [one, #two]\n---")
                .unwrap()
                .content,
            "= First\n= Second\n#one\n#two"
        );
    }

    #[test]
    fn invalid_frontmatter_means_plain_text_only() {
        for bad in [
            "---\ntitle: Incomplete\n# Heading",
            "---\ntitle: Valid\ntags: [one, two\n---\n# Heading",
            "---\nalias: 'unclosed\n---\n# Heading",
            "---\nmissing colon\n---\n# Heading",
            "---\ntitle: one\ntitle: two\n---",
            "---\ntags:\n  - one\n    - two\n---",
            "---\naliAs: \"value\"junk\n---\n# Heading",
        ] {
            assert!(extract(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn extracts_only_visible_metadata_from_markdown() {
        let text = r#"# **North** Coast ###
###### 航海
Prose #project/lighthouse (#tax-2025) #海洋 #fff #aAbBcC https://example.test/#frag
See [[Chart]] [[Harbor|Pier]] [[Café#Map|Escala]] ![[embedded]]
`#code [[Fake]]` and ``a ` #hidden [[Fake]]``
````md
# Fenced
```
#fake [[Fake]]
````
~~~
# Fenced
#fake [[Fake]]
~~~
Setext
======
"#;
        assert_eq!(
            extract(text).unwrap().content,
            "# North Coast\n###### 航海\n#project/lighthouse\n#tax-2025\n#海洋\n[[Chart]]\n[[Harbor|Pier]]\n[[Café|Escala]]"
        );
    }
}
