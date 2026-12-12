//! Minimal, strictly bounded `bplist00` (`NSKeyedArchiver`) decoder for Apple Photos
//! `ZADDITIONALASSETATTRIBUTES.ZREVERSELOCATIONDATA` blobs.
//!
//! Extracts human-readable offline place names (neighborhood, city, state, country)
//! without invoking external tools or network services. Malformed, truncated, or cyclic
//! blobs safely return `None`.

use std::collections::HashMap;

const BPLIST_MAGIC: &[u8; 8] = b"bplist00";
const TRAILER_LEN: usize = 32;
const MAX_OBJECTS: usize = 4096;
const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone)]
enum BplistVal {
    Uid(usize),
    Str(String),
    Array(Vec<usize>),
    Dict(HashMap<String, usize>),
    Other,
}

struct Bplist<'a> {
    data: &'a [u8],
    offsets: Vec<usize>,
    obj_ref_size: usize,
}

impl<'a> Bplist<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if data.len() < BPLIST_MAGIC.len() + TRAILER_LEN || !data.starts_with(BPLIST_MAGIC) {
            return None;
        }
        let trailer = &data[data.len() - TRAILER_LEN..];
        let offset_int_size = trailer[6] as usize;
        let obj_ref_size = trailer[7] as usize;
        if !(1..=8).contains(&offset_int_size) || !(1..=8).contains(&obj_ref_size) {
            return None;
        }
        let num_objects = u64::from_be_bytes(trailer[8..16].try_into().ok()?) as usize;
        let offset_table_start = u64::from_be_bytes(trailer[24..32].try_into().ok()?) as usize;
        if num_objects == 0 || num_objects > MAX_OBJECTS {
            return None;
        }
        let table_bytes = num_objects.checked_mul(offset_int_size)?;
        let table_end = offset_table_start.checked_add(table_bytes)?;
        if table_end > data.len() - TRAILER_LEN {
            return None;
        }
        let mut offsets = Vec::with_capacity(num_objects);
        for i in 0..num_objects {
            let pos = offset_table_start + i * offset_int_size;
            let off = read_be_uint(data, pos, offset_int_size)?;
            if off < BPLIST_MAGIC.len() || off >= offset_table_start {
                return None;
            }
            offsets.push(off);
        }
        Some(Self {
            data,
            offsets,
            obj_ref_size,
        })
    }

    fn read_obj(&self, idx: usize, depth: usize) -> Option<BplistVal> {
        if depth > MAX_DEPTH {
            return None;
        }
        let off = *self.offsets.get(idx)?;
        let marker = *self.data.get(off)?;
        let kind = marker >> 4;
        let info = (marker & 0x0f) as usize;
        match kind {
            // ASCII string
            0x5 => {
                let (len, start) = self.read_count(off + 1, info)?;
                let end = start.checked_add(len)?;
                let slice = self.data.get(start..end)?;
                Some(BplistVal::Str(String::from_utf8_lossy(slice).into_owned()))
            }
            // UTF-16BE string
            0x6 => {
                let (chars, start) = self.read_count(off + 1, info)?;
                let bytes = chars.checked_mul(2)?;
                let end = start.checked_add(bytes)?;
                let slice = self.data.get(start..end)?;
                let units: Vec<u16> = slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Some(BplistVal::Str(String::from_utf16_lossy(&units)))
            }
            // UID (NSKeyedArchiver object reference)
            0x8 => {
                let nbytes = info + 1;
                if nbytes > 8 {
                    return None;
                }
                let uid = read_be_uint(self.data, off + 1, nbytes)?;
                Some(BplistVal::Uid(uid))
            }
            // Array
            0xA => {
                let (count, start) = self.read_count(off + 1, info)?;
                if count > MAX_OBJECTS {
                    return None;
                }
                let mut refs = Vec::with_capacity(count);
                for i in 0..count {
                    let pos = start.checked_add(i.checked_mul(self.obj_ref_size)?)?;
                    refs.push(read_be_uint(self.data, pos, self.obj_ref_size)?);
                }
                Some(BplistVal::Array(refs))
            }
            // Dictionary
            0xD => {
                let (count, start) = self.read_count(off + 1, info)?;
                if count > MAX_OBJECTS {
                    return None;
                }
                let vals_start = start.checked_add(count.checked_mul(self.obj_ref_size)?)?;
                let mut map = HashMap::with_capacity(count);
                for i in 0..count {
                    let k_pos = start.checked_add(i.checked_mul(self.obj_ref_size)?)?;
                    let v_pos = vals_start.checked_add(i.checked_mul(self.obj_ref_size)?)?;
                    let k_ref = read_be_uint(self.data, k_pos, self.obj_ref_size)?;
                    let v_ref = read_be_uint(self.data, v_pos, self.obj_ref_size)?;
                    if let Some(BplistVal::Str(k)) = self.read_obj(k_ref, depth + 1) {
                        map.insert(k, v_ref);
                    }
                }
                Some(BplistVal::Dict(map))
            }
            _ => Some(BplistVal::Other),
        }
    }

    fn read_count(&self, pos: usize, info: usize) -> Option<(usize, usize)> {
        if info < 0x0f {
            return Some((info, pos));
        }
        let int_marker = *self.data.get(pos)?;
        if (int_marker >> 4) != 0x1 {
            return None;
        }
        let nbytes = 1usize.checked_shl((int_marker & 0x0f) as u32)?;
        if nbytes > 8 {
            return None;
        }
        let count = read_be_uint(self.data, pos + 1, nbytes)?;
        Some((count, pos + 1 + nbytes))
    }

    fn resolve_str(&self, idx: usize) -> Option<String> {
        match self.read_obj(idx, 0)? {
            BplistVal::Str(s) => {
                let t = s.trim();
                (!t.is_empty() && t != "$null").then(|| t.to_string())
            }
            BplistVal::Uid(target) => {
                // Follow NSKeyedArchiver UID into the `$objects` array indirectly when needed.
                let _ = target;
                None
            }
            _ => None,
        }
    }
}

fn read_be_uint(data: &[u8], pos: usize, nbytes: usize) -> Option<usize> {
    let slice = data.get(pos..pos.checked_add(nbytes)?)?;
    let mut acc: u64 = 0;
    for &b in slice {
        acc = (acc << 8) | u64::from(b);
    }
    usize::try_from(acc).ok()
}

/// Extracts a clean, deduplicated human-readable place string (e.g.
/// `"Downtown, Austin, Texas, United States"`) from an Apple Photos
/// `ZADDITIONALASSETATTRIBUTES.ZREVERSELOCATIONDATA` binary plist blob.
pub(super) fn extract_place_from_revgeo_bplist(blob: &[u8]) -> Option<String> {
    let bplist = Bplist::parse(blob)?;
    let trailer = &blob[blob.len() - TRAILER_LEN..];
    let top_obj_idx = u64::from_be_bytes(trailer[16..24].try_into().ok()?) as usize;
    let BplistVal::Dict(root) = bplist.read_obj(top_obj_idx, 0)? else {
        return None;
    };
    let objects_ref = *root.get("$objects")?;
    let BplistVal::Array(objects) = bplist.read_obj(objects_ref, 0)? else {
        return None;
    };

    let resolve_archiver_str = |val_ref: usize| -> Option<String> {
        match bplist.read_obj(val_ref, 0)? {
            BplistVal::Str(s) => {
                let t = s.trim();
                (!t.is_empty() && t != "$null").then(|| t.to_string())
            }
            BplistVal::Uid(uid) => {
                let target_ref = *objects.get(uid)?;
                bplist.resolve_str(target_ref)
            }
            _ => None,
        }
    };

    let mut sub_locality: Option<String> = None;
    let mut city: Option<String> = None;
    let mut state: Option<String> = None;
    let mut country: Option<String> = None;
    let mut map_item_names: Vec<String> = Vec::new();

    for &obj_ref in &objects {
        let Some(BplistVal::Dict(dict)) = bplist.read_obj(obj_ref, 0) else {
            continue;
        };
        // `CNPostalAddress` carries structured `_subLocality`, `_city`, `_state`, `_country`.
        if dict.contains_key("_city")
            || dict.contains_key("_country")
            || dict.contains_key("_state")
        {
            if sub_locality.is_none()
                && let Some(&r) = dict.get("_subLocality")
            {
                sub_locality = resolve_archiver_str(r);
            }
            if city.is_none()
                && let Some(&r) = dict.get("_city")
            {
                city = resolve_archiver_str(r);
            }
            if state.is_none()
                && let Some(&r) = dict.get("_state")
            {
                state = resolve_archiver_str(r);
            }
            if country.is_none()
                && let Some(&r) = dict.get("_country")
            {
                country = resolve_archiver_str(r);
            }
        }
        // `PLRevGeoMapItem` / `PLRevGeoMapItemAdditionalPlaceInfo` carries `name` (neighborhood/POI/city).
        if dict.contains_key("placeType")
            && let Some(&r) = dict.get("name")
            && let Some(name) = resolve_archiver_str(r)
        {
            map_item_names.push(name);
        }
    }

    let mut parts: Vec<String> = Vec::new();
    let push_unique = |parts: &mut Vec<String>, val: String| {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return;
        }
        if !parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
            parts.push(trimmed.to_string());
        }
    };

    for candidate in [sub_locality, city, state, country].into_iter().flatten() {
        push_unique(&mut parts, candidate);
    }
    if parts.is_empty() {
        for name in map_item_names.into_iter().take(4) {
            push_unique(&mut parts, name);
        }
    }

    (!parts.is_empty()).then(|| parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal valid `bplist00` buffer from pre-encoded object bytes.
    fn encode_bplist(objects: &[Vec<u8>], top_object: usize) -> Vec<u8> {
        let mut buf = Vec::from(BPLIST_MAGIC.as_slice());
        let mut offsets = Vec::with_capacity(objects.len());
        for obj in objects {
            offsets.push(buf.len());
            buf.extend_from_slice(obj);
        }
        let offset_table_start = buf.len();
        for &off in &offsets {
            buf.extend_from_slice(&(off as u16).to_be_bytes());
        }
        let mut trailer = [0u8; TRAILER_LEN];
        trailer[6] = 2; // offset_int_size = 2
        trailer[7] = 1; // obj_ref_size = 1
        trailer[8..16].copy_from_slice(&(objects.len() as u64).to_be_bytes());
        trailer[16..24].copy_from_slice(&(top_object as u64).to_be_bytes());
        trailer[24..32].copy_from_slice(&(offset_table_start as u64).to_be_bytes());
        buf.extend_from_slice(&trailer);
        buf
    }

    fn bplist_ascii(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        if s.len() < 15 {
            out.push(0x50 | (s.len() as u8));
        } else {
            out.push(0x5f);
            out.push(0x10);
            out.push(s.len() as u8);
        }
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn bplist_utf16(s: &str) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut out = Vec::new();
        out.push(0x60 | (units.len() as u8));
        for u in units {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    }

    fn bplist_uid(id: u8) -> Vec<u8> {
        vec![0x80, id]
    }

    fn bplist_array(refs: &[u8]) -> Vec<u8> {
        let mut out = vec![0xA0 | (refs.len() as u8)];
        out.extend_from_slice(refs);
        out
    }

    fn bplist_dict(pairs: &[(u8, u8)]) -> Vec<u8> {
        let mut out = vec![0xD0 | (pairs.len() as u8)];
        for &(k, _) in pairs {
            out.push(k);
        }
        for &(_, v) in pairs {
            out.push(v);
        }
        out
    }

    #[test]
    fn extracts_city_state_country_from_cn_postal_address_bplist() {
        // Object layout:
        // 0: root dict {"$objects": 1}
        // 1: array [2 ($null), 3 (CNPostalAddress dict), 4 ("Austin"), 5 ("Texas"), 6 ("United States"), 7 ("Downtown")]
        // 2..7: objects referenced above
        // 8..12: keys "$objects", "_city", "_state", "_country", "_subLocality"
        // 13..16: UIDs pointing into $objects indices 2..5 -> Wait: UID(2) -> objects[2] = obj 4 ("Austin")
        let objects = vec![
            bplist_dict(&[(8, 1)]),                                // 0: root
            bplist_array(&[2, 3, 4, 5, 6, 7]),                     // 1: $objects
            bplist_ascii("$null"),                                 // 2: $objects[0]
            bplist_dict(&[(9, 13), (10, 14), (11, 15), (12, 16)]), // 3: $objects[1] CNPostalAddress
            bplist_ascii("Austin"),                                // 4: $objects[2]
            bplist_ascii("Texas"),                                 // 5: $objects[3]
            bplist_ascii("United States"),                         // 6: $objects[4]
            bplist_utf16("Montréal"),                              // 7: $objects[5]
            bplist_ascii("$objects"),                              // 8
            bplist_ascii("_city"),                                 // 9
            bplist_ascii("_state"),                                // 10
            bplist_ascii("_country"),                              // 11
            bplist_ascii("_subLocality"),                          // 12
            bplist_uid(2),                                         // 13 -> $objects[2] ("Austin")
            bplist_uid(3),                                         // 14 -> $objects[3] ("Texas")
            bplist_uid(4), // 15 -> $objects[4] ("United States")
            bplist_uid(5), // 16 -> $objects[5] ("Montréal")
        ];
        let blob = encode_bplist(&objects, 0);
        let place = extract_place_from_revgeo_bplist(&blob).expect("should decode place");
        assert_eq!(place, "Montréal, Austin, Texas, United States");
    }

    #[test]
    fn malformed_or_empty_blobs_return_none() {
        assert_eq!(extract_place_from_revgeo_bplist(b""), None);
        assert_eq!(extract_place_from_revgeo_bplist(b"not a plist"), None);
        assert_eq!(extract_place_from_revgeo_bplist(&[0u8; 64]), None);
    }
}
