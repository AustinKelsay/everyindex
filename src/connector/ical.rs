//! Shared RFC 5545 framing. Only the selected component receives properties.
use super::{
    ConnectorError, IcloudDriveConnector,
    native::{self, Inventory},
};
use jiff::{
    civil::{Date, DateTime},
    tz::TimeZone,
};
use std::{fs, path::Path};

pub(crate) fn is_ics(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ics"))
}

pub(super) fn nanos(secs: i64) -> Option<i64> {
    secs.checked_mul(1_000_000_000)
}

pub(super) trait Component: Default {
    const NAME: &'static str;
    fn property(&mut self, name: &str, params: &str, raw: &str);
    fn emit(
        self,
        calendar: &str,
        inventory: &mut Inventory,
        prefix: &str,
    ) -> Result<(), ConnectorError>;
}

pub(super) fn load<C: Component>(root: &Path, scheme: &str) -> Result<Inventory, ConnectorError> {
    let meta = fs::symlink_metadata(root)?;
    if !(meta.is_dir() || meta.is_file() && is_ics(root)) {
        return Err(ConnectorError::InvalidRoot(root.display().to_string()));
    }
    let prefix = format!("{scheme}{}", native::root_id(root)?);
    let mut inventory = Inventory::default();
    for entry in walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .sort_by_file_name()
    {
        let entry = entry?;
        if !entry.file_type().is_file()
            || !is_ics(entry.path())
            || IcloudDriveConnector::is_dataless_metadata(&entry.metadata()?)
        {
            continue;
        }
        parse::<C>(&fs::read(entry.path())?, &mut inventory, &prefix)?;
    }
    Ok(inventory)
}

// Fold boundaries can even split a UTF-8 code point. Unfold before decoding.
fn parse<C: Component>(
    bytes: &[u8],
    inventory: &mut Inventory,
    prefix: &str,
) -> Result<(), ConnectorError> {
    let mut lines = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .split(|b| *b == b'\n')
        .peekable();
    let mut calendar = String::new();
    let mut component: Option<C> = None;
    let mut nested = Vec::new();
    while let Some(line) = lines.next() {
        let mut buf = line.strip_suffix(b"\r").unwrap_or(line).to_vec();
        while let Some(next) = lines.next_if(|s| matches!(s.first(), Some(b' ' | b'\t'))) {
            let fragment = &next[1..];
            buf.extend_from_slice(fragment.strip_suffix(b"\r").unwrap_or(fragment));
        }
        let line = String::from_utf8_lossy(&buf);
        let Some((header, raw)) = split_unquoted(&line, ':') else {
            continue;
        };
        let (name, params) = split_unquoted(header, ';').unwrap_or((header, ""));
        let name = name.to_ascii_uppercase();
        match name.as_str() {
            "BEGIN" if raw.eq_ignore_ascii_case("VCALENDAR") => {
                calendar.clear();
                component = None;
                nested.clear();
            }
            "BEGIN" if raw.eq_ignore_ascii_case(C::NAME) && nested.is_empty() => {
                component = Some(C::default());
            }
            "BEGIN" => nested.push(raw.to_ascii_uppercase()),
            "END" if raw.eq_ignore_ascii_case("VCALENDAR") => {
                component = None;
                calendar.clear();
                nested.clear();
            }
            "END" if raw.eq_ignore_ascii_case(C::NAME) => {
                if let Some(builder) = component.take()
                    && nested.is_empty()
                {
                    builder.emit(&calendar, inventory, prefix)?;
                }
                nested.clear();
            }
            "END" => {
                if !nested.pop().is_some_and(|n| n.eq_ignore_ascii_case(raw)) {
                    component = None;
                }
            }
            _ if !nested.is_empty() => (),
            _ => {
                if let Some(builder) = &mut component {
                    builder.property(&name, params, raw);
                } else if name == "X-WR-CALNAME" {
                    calendar = unescape(raw);
                }
            }
        }
    }
    Ok(())
}

fn split_unquoted(text: &str, delimiter: char) -> Option<(&str, &str)> {
    let mut quoted = false;
    text.split_once(|c| {
        if c == '"' {
            quoted = !quoted;
        }
        !quoted && c == delimiter
    })
}

pub(super) fn parameter<'a>(mut params: &'a str, key: &str) -> Option<&'a str> {
    while !params.is_empty() {
        let (part, rest) = split_unquoted(params, ';').unwrap_or((params, ""));
        if let Some((k, v)) = part.split_once('=')
            && k.eq_ignore_ascii_case(key)
        {
            return Some(v.trim_matches('"'));
        }
        params = rest;
    }
    None
}

pub(super) fn unescape(value: &str) -> String {
    let mut chars = value.chars();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        let decoded = if c == '\\' {
            match chars.next() {
                Some('N' | 'n') => '\n',
                Some(c @ (',' | ';' | '\\')) => c,
                Some(other) => {
                    text.push('\\');
                    other
                }
                None => '\\',
            }
        } else {
            c
        };
        text.push(decoded);
    }
    text
}

pub(super) fn timestamp(params: &str, raw: &str) -> Option<(i64, bool)> {
    let date =
        parameter(params, "VALUE").map_or(raw.len() == 8, |v| v.eq_ignore_ascii_case("DATE"));
    let instant = if date {
        // Preserve the written civil day under the Catalog's UTC day filters.
        Date::strptime("%Y%m%d", raw)
            .ok()?
            .to_zoned(TimeZone::UTC)
            .ok()?
    } else {
        let (local, zone) = if let Some(utc) = raw.strip_suffix(['Z', 'z']) {
            (utc, TimeZone::UTC)
        } else if let Some(id) = parameter(params, "TZID") {
            (raw, TimeZone::get(id.trim_start_matches('/')).ok()?)
        } else {
            (raw, TimeZone::system())
        };
        DateTime::strptime("%Y%m%dT%H%M%S", local)
            .ok()?
            .to_zoned(zone)
            .ok()?
    };
    let secs = instant.timestamp().as_second();
    nanos(secs).map(|_| (secs, date))
}
