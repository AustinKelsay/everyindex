//! Single-pass, strictly bounded pure-Rust ZIP reader for OOXML and EPUB containers.
//!
//! Enforces compressed file size, central-directory size, raw entry count (before deduplication or
//! metadata allocation), per-entry decompression, total decompression, and CRC-32 integrity using
//! `flate2` and `crc32fast` directly.

use super::{ExtractionLimits, doc_err, normalize_zip_path};
use crate::interpreter::InterpreterError;
use flate2::read::DeflateDecoder;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// OLE2 Compound File Binary signature (encrypted OOXML wrappers and legacy binary Office files).
pub(super) const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Maximum central-directory buffer allocated while opening an archive (16 MiB).
const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    name: String,
    flags: u16,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

/// Safe ZIP reader enforcing entry-count, per-entry, and total decompression budgets in one pass.
pub(crate) struct BoundedZip {
    file: File,
    file_len: u64,
    limits: ExtractionLimits,
    total_read: usize,
    entries: Vec<ZipEntryMeta>,
    by_name: HashMap<String, usize>,
}

impl BoundedZip {
    pub(crate) fn open(path: &Path, limits: ExtractionLimits) -> Result<Self, InterpreterError> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len > limits.max_file_bytes {
            return Err(doc_err(
                path,
                format!(
                    "file size {} bytes exceeds limit of {} bytes",
                    file_len, limits.max_file_bytes
                ),
            ));
        }
        let mut magic = [0u8; 8];
        let n = file.read(&mut magic)?;
        if n >= OLE2_MAGIC.len() && magic == OLE2_MAGIC {
            return Err(doc_err(
                path,
                "encrypted or legacy binary Office document cannot be read without a password",
            ));
        }

        let dir = locate_central_directory(&mut file, file_len, path, limits.max_zip_entries)?;
        let (entries, by_name) = parse_central_directory(&mut file, &dir, path)?;

        Ok(Self {
            file,
            file_len,
            limits,
            total_read: 0,
            entries,
            by_name,
        })
    }

    pub(crate) fn entry_names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub(crate) fn read_entry_optional(
        &mut self,
        doc_path: &Path,
        entry_name: &str,
    ) -> Result<Option<Vec<u8>>, InterpreterError> {
        let normalized = normalize_zip_path(entry_name)
            .ok_or_else(|| doc_err(doc_path, format!("invalid archive path '{entry_name}'")))?;
        let Some(&idx) = self.by_name.get(&normalized) else {
            return Ok(None);
        };
        let meta = self.entries[idx].clone();

        if (meta.flags & 0x0001) != 0 {
            return Err(doc_err(doc_path, "encrypted archive entry cannot be read"));
        }

        let remaining_total = self
            .limits
            .max_total_decompressed_bytes
            .saturating_sub(self.total_read);
        let cap = self.limits.max_entry_bytes.min(remaining_total);

        if meta.uncompressed_size > cap as u64 {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' exceeds decompression limit"),
            ));
        }

        // Parse the 30-byte Local File Header to locate the exact compressed data start.
        if meta.local_header_offset.saturating_add(30) > self.file_len {
            return Err(doc_err(
                doc_path,
                format!("invalid local header offset for '{normalized}'"),
            ));
        }
        self.file.seek(SeekFrom::Start(meta.local_header_offset))?;
        let mut lfh = [0u8; 30];
        self.file.read_exact(&mut lfh)?;
        if &lfh[0..4] != b"PK\x03\x04" {
            return Err(doc_err(
                doc_path,
                format!("invalid local file header signature for '{normalized}'"),
            ));
        }
        let local_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
        let local_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;
        let data_offset = meta
            .local_header_offset
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| {
                doc_err(
                    doc_path,
                    format!("header offset overflow for '{normalized}'"),
                )
            })?;
        let data_end = data_offset
            .checked_add(meta.compressed_size)
            .ok_or_else(|| doc_err(doc_path, format!("entry size overflow for '{normalized}'")))?;
        if data_end > self.file_len {
            return Err(doc_err(
                doc_path,
                format!("truncated archive entry '{normalized}'"),
            ));
        }

        self.file.seek(SeekFrom::Start(data_offset))?;
        let limited_compressed = (&mut self.file).take(meta.compressed_size);
        let mut buf = Vec::new();
        let read_cap = (cap as u64).saturating_add(1);

        match meta.method {
            0 => {
                limited_compressed
                    .take(read_cap)
                    .read_to_end(&mut buf)
                    .map_err(|e| {
                        doc_err(doc_path, format!("failed reading '{normalized}': {e}"))
                    })?;
            }
            8 => {
                let decoder = DeflateDecoder::new(limited_compressed);
                decoder.take(read_cap).read_to_end(&mut buf).map_err(|e| {
                    doc_err(
                        doc_path,
                        format!("failed decompressing '{normalized}': {e}"),
                    )
                })?;
            }
            other => {
                return Err(doc_err(
                    doc_path,
                    format!("unsupported ZIP compression method {other} for '{normalized}'"),
                ));
            }
        }

        if buf.len() > cap {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' exceeds decompression limit"),
            ));
        }
        if buf.len() as u64 != meta.uncompressed_size {
            return Err(doc_err(
                doc_path,
                format!(
                    "size mismatch for archive entry '{normalized}' (expected {}, got {})",
                    meta.uncompressed_size,
                    buf.len()
                ),
            ));
        }
        if crc32fast::hash(&buf) != meta.crc32 {
            return Err(doc_err(
                doc_path,
                format!("CRC-32 mismatch for archive entry '{normalized}'"),
            ));
        }

        self.total_read = self.total_read.saturating_add(buf.len());
        Ok(Some(buf))
    }
}

struct CentralDirLocation {
    entry_count: usize,
    cd_offset: u64,
    cd_size: u64,
}

/// Locates the authoritative outer EOCD (and optional ZIP64 EOCD) in O(64 KiB) tail time,
/// enforcing `max_entries` and `MAX_CENTRAL_DIRECTORY_BYTES` before allocating any metadata.
fn locate_central_directory(
    file: &mut File,
    file_len: u64,
    doc_path: &Path,
    max_entries: usize,
) -> Result<CentralDirLocation, InterpreterError> {
    const EOCD_LEN: usize = 22;
    const MAX_COMMENT: usize = u16::MAX as usize;
    if file_len < EOCD_LEN as u64 {
        return Err(doc_err(doc_path, "invalid ZIP archive: file too short"));
    }

    let tail_len = file_len.min((MAX_COMMENT + EOCD_LEN) as u64) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let mut eocd_rel = None;
    for pos in (0..=tail_len - EOCD_LEN).rev() {
        if &tail[pos..pos + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
            if pos + EOCD_LEN + comment_len == tail_len {
                eocd_rel = Some(pos);
                break;
            }
        }
    }
    let Some(pos) = eocd_rel else {
        return Err(doc_err(
            doc_path,
            "invalid ZIP archive: missing end of central directory",
        ));
    };

    let eocd_offset = tail_start + pos as u64;
    let disk_num = u16::from_le_bytes([tail[pos + 4], tail[pos + 5]]);
    let cd_disk = u16::from_le_bytes([tail[pos + 6], tail[pos + 7]]);
    let entries_disk_32 = u16::from_le_bytes([tail[pos + 8], tail[pos + 9]]);
    let entries_total_32 = u16::from_le_bytes([tail[pos + 10], tail[pos + 11]]);
    let cd_size_32 = u32::from_le_bytes([
        tail[pos + 12],
        tail[pos + 13],
        tail[pos + 14],
        tail[pos + 15],
    ]);
    let cd_offset_32 = u32::from_le_bytes([
        tail[pos + 16],
        tail[pos + 17],
        tail[pos + 18],
        tail[pos + 19],
    ]);

    let may_be_zip64 = disk_num == u16::MAX
        || cd_disk == u16::MAX
        || entries_disk_32 == u16::MAX
        || entries_total_32 == u16::MAX
        || cd_size_32 == u32::MAX
        || cd_offset_32 == u32::MAX;
    let gap_before_eocd = u64::from(cd_offset_32)
        .checked_add(u64::from(cd_size_32))
        .is_none_or(|end| end < eocd_offset);

    // Check for an immediately preceding ZIP64 EOCD Locator (`PK\x06\x07`) when any Zip32 field
    // is saturated or there is room between the central directory and the Zip32 EOCD.
    let zip64 = if may_be_zip64 || gap_before_eocd {
        read_zip64_eocd_if_present(file, eocd_offset, doc_path)?
    } else {
        None
    };

    let (entry_count_u64, cd_size, cd_offset, cd_limit) = if let Some(z64) = zip64 {
        if z64.disk_num != 0 || z64.cd_disk != 0 {
            return Err(doc_err(
                doc_path,
                "multi-disk ZIP archives are not supported",
            ));
        }
        if z64.entries_disk != z64.entries_total {
            return Err(doc_err(
                doc_path,
                "invalid ZIP64 archive: mismatched entry counts",
            ));
        }
        (
            z64.entries_total,
            z64.cd_size,
            z64.cd_offset,
            z64.eocd_offset,
        )
    } else {
        if entries_disk_32 == u16::MAX
            || entries_total_32 == u16::MAX
            || cd_size_32 == u32::MAX
            || cd_offset_32 == u32::MAX
        {
            return Err(doc_err(
                doc_path,
                "invalid ZIP archive: ZIP64 sentinel without valid ZIP64 directory",
            ));
        }
        if disk_num != 0 || cd_disk != 0 {
            return Err(doc_err(
                doc_path,
                "multi-disk ZIP archives are not supported",
            ));
        }
        if entries_disk_32 != entries_total_32 {
            return Err(doc_err(
                doc_path,
                "invalid ZIP archive: mismatched entry counts",
            ));
        }
        (
            u64::from(entries_total_32),
            u64::from(cd_size_32),
            u64::from(cd_offset_32),
            eocd_offset,
        )
    };

    if entry_count_u64 > max_entries as u64 {
        return Err(doc_err(
            doc_path,
            format!("archive entry count {entry_count_u64} exceeds limit of {max_entries}"),
        ));
    }
    if cd_size > MAX_CENTRAL_DIRECTORY_BYTES {
        return Err(doc_err(
            doc_path,
            format!("central directory size {cd_size} exceeds limit"),
        ));
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| doc_err(doc_path, "invalid ZIP archive: central directory overflow"))?;
    if cd_end > cd_limit {
        return Err(doc_err(
            doc_path,
            "invalid ZIP archive: central directory extends past end of directory",
        ));
    }

    Ok(CentralDirLocation {
        entry_count: entry_count_u64 as usize,
        cd_offset,
        cd_size,
    })
}

struct Zip64Eocd {
    eocd_offset: u64,
    disk_num: u32,
    cd_disk: u32,
    entries_disk: u64,
    entries_total: u64,
    cd_size: u64,
    cd_offset: u64,
}

fn read_zip64_eocd_if_present(
    file: &mut File,
    eocd_offset: u64,
    doc_path: &Path,
) -> Result<Option<Zip64Eocd>, InterpreterError> {
    if eocd_offset < 20 {
        return Ok(None);
    }
    let loc_offset = eocd_offset - 20;
    file.seek(SeekFrom::Start(loc_offset))?;
    let mut loc = [0u8; 20];
    file.read_exact(&mut loc)?;
    if &loc[0..4] != b"PK\x06\x07" {
        return Ok(None);
    }
    let locator_disk = u32::from_le_bytes(loc[4..8].try_into().unwrap());
    let z64_offset = u64::from_le_bytes(loc[8..16].try_into().unwrap());
    let num_disks = u32::from_le_bytes(loc[16..20].try_into().unwrap());
    if locator_disk != 0 || num_disks > 1 {
        return Err(doc_err(
            doc_path,
            "multi-disk ZIP64 archives are not supported",
        ));
    }
    if z64_offset.saturating_add(56) > loc_offset {
        return Err(doc_err(doc_path, "invalid ZIP64 EOCD offset"));
    }

    file.seek(SeekFrom::Start(z64_offset))?;
    let mut z64 = [0u8; 56];
    file.read_exact(&mut z64)?;
    if &z64[0..4] != b"PK\x06\x06" {
        return Err(doc_err(doc_path, "invalid ZIP64 EOCD signature"));
    }
    let record_size = u64::from_le_bytes(z64[4..12].try_into().unwrap());
    if record_size < 44 || z64_offset.saturating_add(12).saturating_add(record_size) > loc_offset {
        return Err(doc_err(doc_path, "invalid ZIP64 EOCD size"));
    }

    Ok(Some(Zip64Eocd {
        eocd_offset: z64_offset,
        disk_num: u32::from_le_bytes(z64[16..20].try_into().unwrap()),
        cd_disk: u32::from_le_bytes(z64[20..24].try_into().unwrap()),
        entries_disk: u64::from_le_bytes(z64[24..32].try_into().unwrap()),
        entries_total: u64::from_le_bytes(z64[32..40].try_into().unwrap()),
        cd_size: u64::from_le_bytes(z64[40..48].try_into().unwrap()),
        cd_offset: u64::from_le_bytes(z64[48..56].try_into().unwrap()),
    }))
}

fn parse_central_directory(
    file: &mut File,
    dir: &CentralDirLocation,
    doc_path: &Path,
) -> Result<(Vec<ZipEntryMeta>, HashMap<String, usize>), InterpreterError> {
    file.seek(SeekFrom::Start(dir.cd_offset))?;
    let mut cd = vec![0u8; dir.cd_size as usize];
    file.read_exact(&mut cd)?;

    let mut entries = Vec::with_capacity(dir.entry_count);
    let mut by_name = HashMap::with_capacity(dir.entry_count);
    let mut pos = 0usize;

    for _ in 0..dir.entry_count {
        if pos + 46 > cd.len() {
            return Err(doc_err(doc_path, "truncated ZIP central directory header"));
        }
        if &cd[pos..pos + 4] != b"PK\x01\x02" {
            return Err(doc_err(
                doc_path,
                "invalid ZIP central directory header signature",
            ));
        }
        let flags = u16::from_le_bytes([cd[pos + 8], cd[pos + 9]]);
        let method = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let crc32 = u32::from_le_bytes(cd[pos + 16..pos + 20].try_into().unwrap());
        let comp_32 = u32::from_le_bytes(cd[pos + 20..pos + 24].try_into().unwrap());
        let uncomp_32 = u32::from_le_bytes(cd[pos + 24..pos + 28].try_into().unwrap());
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let offset_32 = u32::from_le_bytes(cd[pos + 42..pos + 46].try_into().unwrap());

        let name_start = pos + 46;
        let extra_start = name_start + name_len;
        let comment_start = extra_start + extra_len;
        let next_pos = comment_start + comment_len;
        if next_pos > cd.len() {
            return Err(doc_err(doc_path, "truncated ZIP central directory entry"));
        }

        let raw_name = String::from_utf8_lossy(&cd[name_start..extra_start]).replace('\\', "/");
        let extra = &cd[extra_start..comment_start];
        let (uncompressed_size, compressed_size, local_header_offset) =
            resolve_zip64_extra(extra, uncomp_32, comp_32, offset_32, doc_path)?;

        let idx = entries.len();
        if let Some(norm) = normalize_zip_path(&raw_name) {
            by_name.insert(norm, idx);
        }
        entries.push(ZipEntryMeta {
            name: raw_name,
            flags,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });
        pos = next_pos;
    }

    Ok((entries, by_name))
}

fn resolve_zip64_extra(
    extra: &[u8],
    uncomp_32: u32,
    comp_32: u32,
    offset_32: u32,
    doc_path: &Path,
) -> Result<(u64, u64, u64), InterpreterError> {
    let need_uncomp = uncomp_32 == u32::MAX;
    let need_comp = comp_32 == u32::MAX;
    let need_offset = offset_32 == u32::MAX;
    if !need_uncomp && !need_comp && !need_offset {
        return Ok((
            u64::from(uncomp_32),
            u64::from(comp_32),
            u64::from(offset_32),
        ));
    }

    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[pos], extra[pos + 1]]);
        let data_len = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        pos += 4;
        if pos + data_len > extra.len() {
            break;
        }
        if header_id == 0x0001 {
            let field = &extra[pos..pos + data_len];
            let mut cursor = 0usize;
            let read_u64 = |cursor: &mut usize| -> Result<u64, InterpreterError> {
                if *cursor + 8 > field.len() {
                    return Err(doc_err(doc_path, "truncated ZIP64 extra field"));
                }
                let val = u64::from_le_bytes(field[*cursor..*cursor + 8].try_into().unwrap());
                *cursor += 8;
                Ok(val)
            };
            let uncomp = if need_uncomp {
                read_u64(&mut cursor)?
            } else {
                u64::from(uncomp_32)
            };
            let comp = if need_comp {
                read_u64(&mut cursor)?
            } else {
                u64::from(comp_32)
            };
            let offset = if need_offset {
                read_u64(&mut cursor)?
            } else {
                u64::from(offset_32)
            };
            return Ok((uncomp, comp, offset));
        }
        pos += data_len;
    }

    Err(doc_err(
        doc_path,
        "missing ZIP64 extra field for saturated entry",
    ))
}
