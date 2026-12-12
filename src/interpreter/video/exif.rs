//! Pure-Rust EXIF capture-time and GPS metadata reader for still images (JPEG/TIFF),
//! plus ISO-8601 timestamp and ISO-6709 coordinate parsers shared with `ffprobe` media probing.

use std::io::Read;
use std::path::Path;

/// Capture timestamp and GPS coordinates extracted from EXIF headers, when present.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ExifMetadata {
    pub captured_at_ns: Option<i64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

/// Reads up to 256 KiB from `path` and parses EXIF capture timestamp and GPS coordinates
/// from JPEG (`APP1 Exif\0\0`) or raw TIFF headers. Best-effort: returns defaults on any error.
pub fn probe_image_exif(path: &Path) -> ExifMetadata {
    const MAX_HEADER_BYTES: usize = 256 * 1024;
    let Ok(file) = std::fs::File::open(path) else {
        return ExifMetadata::default();
    };
    let mut buf = Vec::with_capacity(64 * 1024);
    if file
        .take(MAX_HEADER_BYTES as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return ExifMetadata::default();
    }
    parse_exif_metadata(&buf)
}

/// Parses EXIF capture timestamp and GPS coordinates from JPEG or TIFF bytes.
pub fn parse_exif_metadata(bytes: &[u8]) -> ExifMetadata {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        if let Some(tiff) = find_jpeg_exif_tiff(bytes) {
            return parse_tiff_exif(tiff);
        }
        return ExifMetadata::default();
    }
    if bytes.starts_with(b"II\x2A\x00") || bytes.starts_with(b"MM\x00\x2A") {
        return parse_tiff_exif(bytes);
    }
    ExifMetadata::default()
}

fn find_jpeg_exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            return None;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let marker = bytes[pos];
        pos += 1;
        // SOS or EOI ends header metadata.
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        // Standalone markers without length.
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            return None;
        }
        let payload = &bytes[pos + 2..pos + seg_len];
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return Some(&payload[6..]);
        }
        pos += seg_len;
    }
    None
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8], off: usize) -> Option<u16> {
        let s = b.get(off..off.checked_add(2)?)?;
        Some(match self {
            Endian::Little => u16::from_le_bytes([s[0], s[1]]),
            Endian::Big => u16::from_be_bytes([s[0], s[1]]),
        })
    }

    fn u32(self, b: &[u8], off: usize) -> Option<u32> {
        let s = b.get(off..off.checked_add(4)?)?;
        Some(match self {
            Endian::Little => u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            Endian::Big => u32::from_be_bytes([s[0], s[1], s[2], s[3]]),
        })
    }
}

fn parse_tiff_exif(tiff: &[u8]) -> ExifMetadata {
    let endian = if tiff.starts_with(b"II\x2A\x00") {
        Endian::Little
    } else if tiff.starts_with(b"MM\x00\x2A") {
        Endian::Big
    } else {
        return ExifMetadata::default();
    };
    let Some(ifd0_off) = endian.u32(tiff, 4).map(|v| v as usize) else {
        return ExifMetadata::default();
    };

    let mut date_modify: Option<String> = None;
    let mut date_original: Option<String> = None;
    let mut date_digitized: Option<String> = None;
    let mut tz_offset_original: Option<String> = None;
    let mut exif_ifd_off: Option<usize> = None;
    let mut gps_ifd_off: Option<usize> = None;

    for_each_ifd_entry(
        tiff,
        endian,
        ifd0_off,
        |tag, ty, count, val_off| match tag {
            0x0132 => date_modify = read_ascii(tiff, ty, count, val_off),
            0x8769 => {
                exif_ifd_off = read_u32_scalar(tiff, endian, ty, count, val_off).map(|v| v as usize)
            }
            0x8825 => {
                gps_ifd_off = read_u32_scalar(tiff, endian, ty, count, val_off).map(|v| v as usize)
            }
            _ => {}
        },
    );

    if let Some(off) = exif_ifd_off {
        for_each_ifd_entry(tiff, endian, off, |tag, ty, count, val_off| match tag {
            0x9003 => date_original = read_ascii(tiff, ty, count, val_off),
            0x9004 => date_digitized = read_ascii(tiff, ty, count, val_off),
            0x9011 => tz_offset_original = read_ascii(tiff, ty, count, val_off),
            _ => {}
        });
    }

    let mut lat_ref: Option<String> = None;
    let mut lon_ref: Option<String> = None;
    let mut lat_dms: Option<[f64; 3]> = None;
    let mut lon_dms: Option<[f64; 3]> = None;
    if let Some(off) = gps_ifd_off {
        for_each_ifd_entry(tiff, endian, off, |tag, ty, count, val_off| match tag {
            0x0001 => lat_ref = read_ascii(tiff, ty, count, val_off),
            0x0002 => lat_dms = read_rational3(tiff, endian, ty, count, val_off),
            0x0003 => lon_ref = read_ascii(tiff, ty, count, val_off),
            0x0004 => lon_dms = read_rational3(tiff, endian, ty, count, val_off),
            _ => {}
        });
    }

    let raw_date = date_original.or(date_digitized).or(date_modify);
    let captured_at_ns = raw_date.as_deref().and_then(|d| {
        let with_tz = match tz_offset_original.as_deref() {
            Some(tz) if !tz.trim().is_empty() => format!("{} {}", d.trim(), tz.trim()),
            _ => d.trim().to_string(),
        };
        parse_iso8601_to_unix_ns(&with_tz).or_else(|| parse_iso8601_to_unix_ns(d))
    });

    let coords = match (lat_dms, lon_dms) {
        (Some(la), Some(lo)) => {
            let mut lat = la[0] + la[1] / 60.0 + la[2] / 3600.0;
            let mut lon = lo[0] + lo[1] / 60.0 + lo[2] / 3600.0;
            if lat_ref
                .as_deref()
                .is_some_and(|r| r.trim().eq_ignore_ascii_case("S"))
            {
                lat = -lat;
            }
            if lon_ref
                .as_deref()
                .is_some_and(|r| r.trim().eq_ignore_ascii_case("W"))
            {
                lon = -lon;
            }
            if lat.is_finite()
                && lon.is_finite()
                && (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lon)
            {
                Some((lat, lon))
            } else {
                None
            }
        }
        _ => None,
    };

    ExifMetadata {
        captured_at_ns,
        latitude: coords.map(|(lat, _)| lat),
        longitude: coords.map(|(_, lon)| lon),
    }
}

fn for_each_ifd_entry(
    tiff: &[u8],
    endian: Endian,
    ifd_off: usize,
    mut f: impl FnMut(u16, u16, usize, usize),
) {
    let Some(count) = endian.u16(tiff, ifd_off).map(|c| c as usize) else {
        return;
    };
    let capped = count.min(256);
    for i in 0..capped {
        let Some(entry_off) = ifd_off.checked_add(2).and_then(|b| b.checked_add(i * 12)) else {
            break;
        };
        let (Some(tag), Some(ty), Some(cnt)) = (
            endian.u16(tiff, entry_off),
            endian.u16(tiff, entry_off + 2),
            endian.u32(tiff, entry_off + 4),
        ) else {
            break;
        };
        let val_field_off = entry_off + 8;
        let type_size = match ty {
            1 | 2 | 6 | 7 => 1usize,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => continue,
        };
        let Some(total_bytes) = (cnt as usize).checked_mul(type_size) else {
            continue;
        };
        let data_off = if total_bytes <= 4 {
            val_field_off
        } else {
            let Some(ptr) = endian.u32(tiff, val_field_off).map(|v| v as usize) else {
                continue;
            };
            ptr
        };
        f(tag, ty, cnt as usize, data_off);
    }
}

fn read_ascii(tiff: &[u8], ty: u16, count: usize, off: usize) -> Option<String> {
    if ty != 2 || count == 0 || count > 256 {
        return None;
    }
    let slice = tiff.get(off..off.checked_add(count)?)?;
    let trimmed = slice.split(|&b| b == 0).next().unwrap_or(slice);
    let s = String::from_utf8_lossy(trimmed).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn read_u32_scalar(tiff: &[u8], endian: Endian, ty: u16, count: usize, off: usize) -> Option<u32> {
    if count != 1 {
        return None;
    }
    match ty {
        4 => endian.u32(tiff, off),
        3 => endian.u16(tiff, off).map(u32::from),
        _ => None,
    }
}

fn read_rational3(
    tiff: &[u8],
    endian: Endian,
    ty: u16,
    count: usize,
    off: usize,
) -> Option<[f64; 3]> {
    if ty != 5 || count < 3 {
        return None;
    }
    let mut out = [0.0f64; 3];
    for (idx, slot) in out.iter_mut().enumerate() {
        let pos = off.checked_add(idx * 8)?;
        let num = endian.u32(tiff, pos)?;
        let den = endian.u32(tiff, pos + 4)?;
        if den == 0 {
            return None;
        }
        *slot = f64::from(num) / f64::from(den);
    }
    Some(out)
}

/// Converts a UTC civil date `(year, month 1..=12, day 1..=31)` to days since Unix epoch
/// (1970-01-01) using Howard Hinnant's algorithm.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Returns the number of calendar days in `(year, month 1..=12)`.
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

pub fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Parses ISO-8601 (`2025-03-14T18:22:05Z`, `2025-03-14T18:22:05-05:00`) or EXIF
/// (`2025:03:14 18:22:05`, `2025:03:14 18:22:05 -05:00`) timestamps into Unix epoch nanoseconds.
pub fn parse_iso8601_to_unix_ns(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 10 {
        return None;
    }
    let bytes = s.as_bytes();
    let sep1 = bytes.get(4).copied()?;
    let sep2 = bytes.get(7).copied()?;
    if !matches!(sep1, b'-' | b':') || sep1 != sep2 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let days = days_from_civil(year, month, day)?;

    let mut hour = 0i64;
    let mut min = 0i64;
    let mut sec = 0i64;
    let mut tz_offset_secs = 0i64;

    if s.len() > 10 {
        let rest = s[10..].trim_start_matches(['T', 't', ' ']);
        if rest.len() >= 8 && rest.as_bytes()[2] == b':' && rest.as_bytes()[5] == b':' {
            hour = rest.get(0..2)?.parse().ok()?;
            min = rest.get(3..5)?.parse().ok()?;
            sec = rest.get(6..8)?.parse().ok()?;
            if !(0..24).contains(&hour) || !(0..60).contains(&min) || !(0..=60).contains(&sec) {
                return None;
            }
            let mut tail = &rest[8..];
            if let Some(after_dot) = tail.strip_prefix('.') {
                let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
                tail = &after_dot[frac_len..];
            }
            tail = tail.trim();
            if !tail.is_empty() && !tail.eq_ignore_ascii_case("Z") {
                let sign = match tail.as_bytes().first().copied()? {
                    b'+' => 1i64,
                    b'-' => -1i64,
                    _ => return None,
                };
                let tz = &tail[1..];
                let (tzh, tzm): (i64, i64) = if let Some((h, m)) = tz.split_once(':') {
                    (h.parse().ok()?, m.parse().ok()?)
                } else if tz.len() == 4 {
                    (tz[0..2].parse().ok()?, tz[2..4].parse().ok()?)
                } else if tz.len() == 2 {
                    (tz.parse().ok()?, 0)
                } else {
                    return None;
                };
                if !(0..=23).contains(&tzh) || !(0..60).contains(&tzm) {
                    return None;
                }
                tz_offset_secs = sign * (tzh * 3600 + tzm * 60);
            }
        }
    }

    let unix_secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec)?
        .checked_sub(tz_offset_secs)?;
    if unix_secs <= 0 {
        return None;
    }
    unix_secs.checked_mul(1_000_000_000)
}

/// Parses ISO-6709 location tags emitted by QuickTime/MP4 containers (e.g.
/// `"+30.2672-097.7431/"` or `"+30.2672-097.7431+150.000/"`).
pub fn parse_iso6709_coords(raw: &str) -> Option<(f64, f64)> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.len() < 4 {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !matches!(first, b'+' | b'-') {
        return None;
    }
    let lon_start = trimmed[1..].find(['+', '-']).map(|i| i + 1)?;
    let alt_start = trimmed[lon_start + 1..]
        .find(['+', '-'])
        .map(|i| lon_start + 1 + i)
        .unwrap_or(trimmed.len());
    let lat: f64 = trimmed[..lon_start].parse().ok()?;
    let lon: f64 = trimmed[lon_start..alt_start].parse().ok()?;
    if lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
    {
        Some((lat, lon))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso8601_and_exif_timestamps_with_timezone() {
        let utc = parse_iso8601_to_unix_ns("2025-03-14T18:22:05Z").unwrap();
        let exif = parse_iso8601_to_unix_ns("2025:03:14 13:22:05 -05:00").unwrap();
        assert_eq!(utc, exif);
        // Leap day 2024-02-29 is valid; 2025-02-29 is rejected.
        assert!(parse_iso8601_to_unix_ns("2024-02-29T00:00:00Z").is_some());
        assert!(parse_iso8601_to_unix_ns("2025-02-29T00:00:00Z").is_none());
    }

    #[test]
    fn parses_iso6709_video_locations() {
        let (lat, lon) = parse_iso6709_coords("+30.2672-097.7431+149.2/").unwrap();
        assert!((lat - 30.2672).abs() < 1e-6);
        assert!((lon - (-97.7431)).abs() < 1e-6);
        assert_eq!(parse_iso6709_coords("invalid"), None);
    }

    #[test]
    fn parses_synthetic_jpeg_exif_date_and_gps() {
        // Build a minimal little-endian TIFF inside JPEG APP1 Exif\0\0 with:
        // IFD0: ExifIFD ptr (0x8769), GPSInfo ptr (0x8825)
        // ExifIFD: DateTimeOriginal (0x9003) = "2025:03:15 10:30:00\0"
        // GPSIFD: N, 30 deg 16 min 0 sec; W, 97 deg 44 min 35 sec
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II\x2A\x00");
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at offset 8

        let ifd0_off = 8usize;
        let exif_ifd_off = ifd0_off + 2 + 2 * 12 + 4; // 38
        let gps_ifd_off = exif_ifd_off + 2 + 12 + 4; // 56
        let data_start = gps_ifd_off + 2 + 4 * 12 + 4; // 110
        let date_str = b"2025:03:15 10:30:00\0";
        let date_off = data_start;
        let lat_off = date_off + date_str.len();
        let lon_off = lat_off + 24;

        // IFD0 (2 entries)
        tiff.extend_from_slice(&2u16.to_le_bytes());
        // ExifIFD pointer
        tiff.extend_from_slice(&0x8769u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&(exif_ifd_off as u32).to_le_bytes());
        // GPSInfo pointer
        tiff.extend_from_slice(&0x8825u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&(gps_ifd_off as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        // ExifIFD (1 entry)
        assert_eq!(tiff.len(), exif_ifd_off);
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x9003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(date_str.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&(date_off as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        // GPSIFD (4 entries)
        assert_eq!(tiff.len(), gps_ifd_off);
        tiff.extend_from_slice(&4u16.to_le_bytes());
        // LatRef = "N\0"
        tiff.extend_from_slice(&0x0001u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&2u32.to_le_bytes());
        tiff.extend_from_slice(b"N\0\0\0");
        // Lat = 30, 16, 0
        tiff.extend_from_slice(&0x0002u16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&3u32.to_le_bytes());
        tiff.extend_from_slice(&(lat_off as u32).to_le_bytes());
        // LonRef = "W\0"
        tiff.extend_from_slice(&0x0003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&2u32.to_le_bytes());
        tiff.extend_from_slice(b"W\0\0\0");
        // Lon = 97, 44, 35
        tiff.extend_from_slice(&0x0004u16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&3u32.to_le_bytes());
        tiff.extend_from_slice(&(lon_off as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        // Data area
        assert_eq!(tiff.len(), date_off);
        tiff.extend_from_slice(date_str);
        assert_eq!(tiff.len(), lat_off);
        for (n, d) in [(30u32, 1u32), (16, 1), (0, 1)] {
            tiff.extend_from_slice(&n.to_le_bytes());
            tiff.extend_from_slice(&d.to_le_bytes());
        }
        assert_eq!(tiff.len(), lon_off);
        for (n, d) in [(97u32, 1u32), (44, 1), (35, 1)] {
            tiff.extend_from_slice(&n.to_le_bytes());
            tiff.extend_from_slice(&d.to_le_bytes());
        }

        // Wrap in JPEG SOI + APP1 Exif\0\0 + EOI
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        let seg_len = (2 + 6 + tiff.len()) as u16;
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(&tiff);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let meta = parse_exif_metadata(&jpeg);
        assert_eq!(
            meta.captured_at_ns,
            parse_iso8601_to_unix_ns("2025-03-15T10:30:00Z")
        );
        assert!((meta.latitude.unwrap() - (30.0 + 16.0 / 60.0)).abs() < 1e-6);
        assert!((meta.longitude.unwrap() - (-(97.0 + 44.0 / 60.0 + 35.0 / 3600.0))).abs() < 1e-6);
    }
}
