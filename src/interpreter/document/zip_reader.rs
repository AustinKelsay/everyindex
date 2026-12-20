//! Single-pass, strictly bounded pure-Rust ZIP reader for OOXML, ODF, Apple iWork, and EPUB containers.
//!
//! Enforces compressed file size, central-directory size, raw entry count (before deduplication or
//! metadata allocation), per-entry decompression, total decompression, and CRC-32 integrity using
//! `flate2` and `crc32fast` directly.

use super::{ExtractionLimits, doc_err, normalize_zip_path};
use crate::interpreter::InterpreterError;
use flate2::read::DeflateDecoder;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// OLE2 Compound File Binary signature (encrypted OOXML wrappers and legacy binary Office files).
pub(super) const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Maximum central-directory buffer allocated while opening an archive (16 MiB).
const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    name: String,
    raw_name_bytes: Vec<u8>,
    flags: u16,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    uses_zip64_sizes: bool,
}

/// Safe ZIP reader enforcing entry-count, compressed-byte, per-entry, and total decompression
/// budgets in one pass.
pub(crate) struct BoundedZip<R = File> {
    file: R,
    cd_offset: u64,
    limits: ExtractionLimits,
    total_read: usize,
    total_compressed_read: u64,
    entries: Vec<ZipEntryMeta>,
    by_name: HashMap<String, usize>,
}

impl BoundedZip<File> {
    pub(crate) fn open(path: &Path, limits: ExtractionLimits) -> Result<Self, InterpreterError> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        Self::open_reader(file, file_len, path, limits)
    }

    pub(crate) fn open_file(
        file: File,
        file_len: u64,
        path: &Path,
        limits: ExtractionLimits,
    ) -> Result<Self, InterpreterError> {
        Self::open_reader(file, file_len, path, limits)
    }
}

impl BoundedZip<Cursor<Vec<u8>>> {
    pub(crate) fn open_bytes(
        bytes: Vec<u8>,
        path: &Path,
        limits: ExtractionLimits,
    ) -> Result<Self, InterpreterError> {
        let file_len = bytes.len() as u64;
        Self::open_reader(Cursor::new(bytes), file_len, path, limits)
    }
}

impl<R: Read + Seek> BoundedZip<R> {
    fn open_reader(
        mut file: R,
        file_len: u64,
        path: &Path,
        limits: ExtractionLimits,
    ) -> Result<Self, InterpreterError> {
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
            cd_offset: dir.cd_offset,
            limits,
            total_read: 0,
            total_compressed_read: 0,
            entries,
            by_name,
        })
    }

    pub(crate) fn remaining_decompressed_budget(&self) -> usize {
        self.limits
            .max_total_decompressed_bytes
            .saturating_sub(self.total_read)
    }

    pub(crate) fn entry_names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub(crate) fn read_entry_optional(
        &mut self,
        doc_path: &Path,
        entry_name: &str,
    ) -> Result<Option<Vec<u8>>, InterpreterError> {
        self.read_entry_optional_capped(
            doc_path,
            entry_name,
            self.limits.max_entry_bytes,
            usize::MAX,
        )
    }

    pub(crate) fn read_entry_optional_capped(
        &mut self,
        doc_path: &Path,
        entry_name: &str,
        max_entry_bytes: usize,
        max_remaining_total: usize,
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

        let remaining_compressed = (self.limits.max_total_decompressed_bytes as u64)
            .saturating_sub(self.total_compressed_read)
            .min(max_remaining_total as u64);
        let compressed_cap = (max_entry_bytes as u64).min(remaining_compressed);
        if meta.compressed_size > compressed_cap {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' exceeds compressed size limit"),
            ));
        }

        let remaining_total = self
            .limits
            .max_total_decompressed_bytes
            .saturating_sub(self.total_read)
            .min(max_remaining_total);
        let cap = max_entry_bytes.min(remaining_total);

        if meta.uncompressed_size > cap as u64 {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' exceeds decompression limit"),
            ));
        }

        if meta.method == 0 && meta.compressed_size != meta.uncompressed_size {
            return Err(doc_err(
                doc_path,
                format!("stored archive entry '{normalized}' has mismatched sizes"),
            ));
        }

        // Parse and validate the 30-byte Local File Header, name, extra field, and bounds against
        // the start of the central directory.
        if meta
            .local_header_offset
            .checked_add(30)
            .is_none_or(|end| end > self.cd_offset)
        {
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
        let local_flags = u16::from_le_bytes([lfh[6], lfh[7]]);
        let local_method = u16::from_le_bytes([lfh[8], lfh[9]]);
        let local_crc32 = u32::from_le_bytes(lfh[14..18].try_into().unwrap());
        let local_comp_32 = u32::from_le_bytes(lfh[18..22].try_into().unwrap());
        let local_uncomp_32 = u32::from_le_bytes(lfh[22..26].try_into().unwrap());
        let local_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
        let local_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;

        if local_flags != meta.flags || local_method != meta.method {
            return Err(doc_err(
                doc_path,
                format!("local header flags/method mismatch for '{normalized}'"),
            ));
        }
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
        if data_end > self.cd_offset {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' extends past central directory start"),
            ));
        }

        if local_name_len as usize != meta.raw_name_bytes.len() {
            return Err(doc_err(
                doc_path,
                format!("local header filename mismatch for '{normalized}'"),
            ));
        }
        let mut local_name = vec![0u8; local_name_len as usize];
        self.file.read_exact(&mut local_name)?;
        if local_name != meta.raw_name_bytes {
            return Err(doc_err(
                doc_path,
                format!("local header filename mismatch for '{normalized}'"),
            ));
        }
        let mut local_extra = vec![0u8; local_extra_len as usize];
        self.file.read_exact(&mut local_extra)?;

        let has_data_descriptor = (meta.flags & 0x0008) != 0;
        let (local_uncomp, local_comp, _) =
            resolve_zip64_extra(&local_extra, local_uncomp_32, local_comp_32, 0, doc_path)?;
        let matches_cd = local_crc32 == meta.crc32
            && local_comp == meta.compressed_size
            && local_uncomp == meta.uncompressed_size;
        let is_dd_placeholder =
            has_data_descriptor && local_crc32 == 0 && local_comp == 0 && local_uncomp == 0;
        if !matches_cd && !is_dd_placeholder {
            return Err(doc_err(
                doc_path,
                format!("local header CRC/size mismatch for '{normalized}'"),
            ));
        }

        // Charge the cumulative compressed-byte budget as soon as payload reading starts so failed
        // reads cannot bypass the budget if a caller reuses `BoundedZip`.
        self.total_compressed_read = self
            .total_compressed_read
            .saturating_add(meta.compressed_size);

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
                let mut decoder = DeflateDecoder::new(limited_compressed);
                (&mut decoder)
                    .take(read_cap)
                    .read_to_end(&mut buf)
                    .map_err(|e| {
                        doc_err(
                            doc_path,
                            format!("failed decompressing '{normalized}': {e}"),
                        )
                    })?;
                if buf.len() > cap {
                    return Err(doc_err(
                        doc_path,
                        format!("archive entry '{normalized}' exceeds decompression limit"),
                    ));
                }
                if decoder.total_in() != meta.compressed_size {
                    return Err(doc_err(
                        doc_path,
                        format!(
                            "unconsumed compressed bytes in archive entry '{normalized}' (consumed {}, declared {})",
                            decoder.total_in(),
                            meta.compressed_size
                        ),
                    ));
                }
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

        if has_data_descriptor {
            let is_zip64_dd = meta.uses_zip64_sizes || has_zip64_extra(&local_extra);
            validate_data_descriptor(
                &mut self.file,
                data_end,
                self.cd_offset,
                &meta,
                is_zip64_dd,
                doc_path,
                &normalized,
            )?;
        }

        self.total_read = self.total_read.saturating_add(buf.len());
        Ok(Some(buf))
    }
}

fn has_zip64_extra(extra: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[pos], extra[pos + 1]]);
        let data_len = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        pos += 4;
        if pos + data_len > extra.len() {
            break;
        }
        if header_id == 0x0001 {
            return true;
        }
        pos += data_len;
    }
    false
}

fn validate_data_descriptor<R: Read + Seek>(
    file: &mut R,
    data_end: u64,
    cd_offset: u64,
    meta: &ZipEntryMeta,
    is_zip64: bool,
    doc_path: &Path,
    normalized: &str,
) -> Result<(), InterpreterError> {
    let body_len: usize = if is_zip64 { 20 } else { 12 };
    let available = cd_offset.saturating_sub(data_end);
    if available < body_len as u64 {
        return Err(doc_err(
            doc_path,
            format!("missing or truncated data descriptor for '{normalized}'"),
        ));
    }
    let read_len = available.min((4 + body_len) as u64) as usize;
    file.seek(SeekFrom::Start(data_end))?;
    let mut dd = [0u8; 24];
    file.read_exact(&mut dd[..read_len])?;

    let matches_body = |slice: &[u8]| -> bool {
        if slice.len() < body_len {
            return false;
        }
        let crc = u32::from_le_bytes(slice[0..4].try_into().unwrap());
        let (comp, uncomp) = if is_zip64 {
            (
                u64::from_le_bytes(slice[4..12].try_into().unwrap()),
                u64::from_le_bytes(slice[12..20].try_into().unwrap()),
            )
        } else {
            (
                u64::from(u32::from_le_bytes(slice[4..8].try_into().unwrap())),
                u64::from(u32::from_le_bytes(slice[8..12].try_into().unwrap())),
            )
        };
        crc == meta.crc32 && comp == meta.compressed_size && uncomp == meta.uncompressed_size
    };

    if read_len >= 4 + body_len && &dd[0..4] == b"PK\x07\x08" && matches_body(&dd[4..4 + body_len])
    {
        return Ok(());
    }
    if matches_body(&dd[..body_len]) {
        return Ok(());
    }
    Err(doc_err(
        doc_path,
        format!("invalid or mismatched data descriptor for '{normalized}'"),
    ))
}

struct CentralDirLocation {
    entry_count: usize,
    cd_offset: u64,
    cd_size: u64,
}

struct FramedCandidate {
    entry_count_u64: u64,
    cd_offset: u64,
    cd_size: u64,
}

/// Locates the authoritative outer EOCD (and optional ZIP64 EOCD) in O(64 KiB) tail time,
/// validating footer framing against comment decoys and enforcing `max_entries` and
/// `MAX_CENTRAL_DIRECTORY_BYTES` before allocating any central-directory metadata.
fn locate_central_directory<R: Read + Seek>(
    file: &mut R,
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

    let mut matched: Option<FramedCandidate> = None;
    let mut saw_eocd_sig = false;
    let mut first_error: Option<InterpreterError> = None;

    for pos in (0..=tail_len - EOCD_LEN).rev() {
        if &tail[pos..pos + 4] != b"PK\x05\x06" {
            continue;
        }
        let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
        if pos + EOCD_LEN + comment_len != tail_len {
            continue;
        }
        saw_eocd_sig = true;

        match try_frame_eocd_candidate(file, &tail, tail_start, pos, doc_path, max_entries) {
            Ok(Some(candidate)) => {
                if matched.is_some() {
                    return Err(doc_err(
                        doc_path,
                        "invalid ZIP archive: ambiguous end of central directory",
                    ));
                }
                matched = Some(candidate);
            }
            Ok(None) => {}
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    let Some(cand) = matched else {
        if let Some(err) = first_error {
            return Err(err);
        }
        let msg = if saw_eocd_sig {
            "invalid ZIP archive: malformed end of central directory"
        } else {
            "invalid ZIP archive: missing end of central directory"
        };
        return Err(doc_err(doc_path, msg));
    };

    if cand.entry_count_u64 > max_entries as u64 {
        return Err(doc_err(
            doc_path,
            format!(
                "archive entry count {} exceeds limit of {max_entries}",
                cand.entry_count_u64
            ),
        ));
    }
    if cand.cd_size > MAX_CENTRAL_DIRECTORY_BYTES {
        return Err(doc_err(
            doc_path,
            format!("central directory size {} exceeds limit", cand.cd_size),
        ));
    }

    Ok(CentralDirLocation {
        entry_count: cand.entry_count_u64 as usize,
        cd_offset: cand.cd_offset,
        cd_size: cand.cd_size,
    })
}

fn try_frame_eocd_candidate<R: Read + Seek>(
    file: &mut R,
    tail: &[u8],
    tail_start: u64,
    pos: usize,
    doc_path: &Path,
    max_entries: usize,
) -> Result<Option<FramedCandidate>, InterpreterError> {
    let eocd_offset = tail_start + pos as u64;
    let disk_num = u16::from_le_bytes([tail[pos + 4], tail[pos + 5]]);
    let cd_disk = u16::from_le_bytes([tail[pos + 6], tail[pos + 7]]);
    let entries_disk_32 = u16::from_le_bytes([tail[pos + 8], tail[pos + 9]]);
    let entries_total_32 = u16::from_le_bytes([tail[pos + 10], tail[pos + 11]]);
    let cd_size_32 = u32::from_le_bytes(tail[pos + 12..pos + 16].try_into().unwrap());
    let cd_offset_32 = u32::from_le_bytes(tail[pos + 16..pos + 20].try_into().unwrap());

    let has_sentinel = entries_disk_32 == u16::MAX
        || entries_total_32 == u16::MAX
        || cd_size_32 == u32::MAX
        || cd_offset_32 == u32::MAX;
    let may_be_zip64 = has_sentinel || disk_num == u16::MAX || cd_disk == u16::MAX;
    let gap_before_eocd = u64::from(cd_offset_32)
        .checked_add(u64::from(cd_size_32))
        .is_none_or(|end| end < eocd_offset);

    let zip64 = if may_be_zip64 || gap_before_eocd {
        read_zip64_eocd_if_present(file, tail, tail_start, pos, eocd_offset, doc_path)?
    } else {
        None
    };

    let (entry_count_u64, cd_size, cd_offset, cd_limit) = if let Some(z64) = zip64 {
        if z64.disk_num != 0 || z64.cd_disk != 0 || z64.entries_disk != z64.entries_total {
            return Ok(None);
        }
        (
            z64.entries_total,
            z64.cd_size,
            z64.cd_offset,
            z64.eocd_offset,
        )
    } else {
        if has_sentinel {
            return Err(doc_err(
                doc_path,
                "invalid ZIP archive: ZIP64 sentinel without valid ZIP64 directory",
            ));
        }
        if disk_num != 0 || cd_disk != 0 || entries_disk_32 != entries_total_32 {
            return Ok(None);
        }
        (
            u64::from(entries_total_32),
            u64::from(cd_size_32),
            u64::from(cd_offset_32),
            eocd_offset,
        )
    };

    let Some(cd_end) = cd_offset.checked_add(cd_size) else {
        return Ok(None);
    };
    if cd_end != cd_limit {
        return Ok(None);
    }

    // O(1) header signature verification at `cd_offset` without reading or allocating the directory.
    // If a framed footer already violates `max_entries` or `MAX_CENTRAL_DIRECTORY_BYTES`, surface
    // that limit error when no other valid footer exists in the tail.
    if entry_count_u64 > 0 {
        if entry_count_u64
            .checked_mul(46)
            .is_none_or(|min_cd| cd_size < min_cd)
        {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(cd_offset))?;
        let mut sig = [0u8; 4];
        file.read_exact(&mut sig)?;
        if &sig != b"PK\x01\x02" {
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
            return Ok(None);
        }
    } else if cd_size > 0 {
        if cd_size < 6 {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(cd_offset))?;
        let mut sig = [0u8; 6];
        file.read_exact(&mut sig)?;
        let sig_len = u16::from_le_bytes([sig[4], sig[5]]) as u64;
        if &sig[0..4] != b"PK\x05\x05" || 6 + sig_len != cd_size {
            return Ok(None);
        }
    }

    Ok(Some(FramedCandidate {
        entry_count_u64,
        cd_offset,
        cd_size,
    }))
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

fn read_zip64_eocd_if_present<R: Read + Seek>(
    file: &mut R,
    tail: &[u8],
    tail_start: u64,
    eocd_pos: usize,
    eocd_offset: u64,
    doc_path: &Path,
) -> Result<Option<Zip64Eocd>, InterpreterError> {
    if eocd_offset < 20 {
        return Ok(None);
    }
    let loc_offset = eocd_offset - 20;
    let mut loc = [0u8; 20];
    if eocd_pos >= 20 {
        loc.copy_from_slice(&tail[eocd_pos - 20..eocd_pos]);
    } else {
        debug_assert_eq!(tail_start + eocd_pos as u64, eocd_offset);
        file.seek(SeekFrom::Start(loc_offset))?;
        file.read_exact(&mut loc)?;
    }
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
        return Ok(None);
    }

    file.seek(SeekFrom::Start(z64_offset))?;
    let mut z64 = [0u8; 56];
    file.read_exact(&mut z64)?;
    if &z64[0..4] != b"PK\x06\x06" {
        return Ok(None);
    }
    let record_size = u64::from_le_bytes(z64[4..12].try_into().unwrap());
    if record_size < 44
        || z64_offset
            .checked_add(12)
            .and_then(|v| v.checked_add(record_size))
            != Some(loc_offset)
    {
        return Ok(None);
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

fn parse_central_directory<R: Read + Seek>(
    file: &mut R,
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

        let raw_name_bytes = cd[name_start..extra_start].to_vec();
        let raw_name = String::from_utf8_lossy(&raw_name_bytes).replace('\\', "/");
        let extra = &cd[extra_start..comment_start];
        let uses_zip64_sizes = comp_32 == u32::MAX || uncomp_32 == u32::MAX;
        let (uncompressed_size, compressed_size, local_header_offset) =
            resolve_zip64_extra(extra, uncomp_32, comp_32, offset_32, doc_path)?;

        // Directory markers count toward the archive's entry budget but are excluded from file
        // lookup and enumeration. Non-directory entries must have unique normalized names.
        if !raw_name.ends_with('/')
            && let Some(norm) = normalize_zip_path(&raw_name)
        {
            let idx = entries.len();
            if by_name.insert(norm.clone(), idx).is_some() {
                return Err(doc_err(
                    doc_path,
                    format!("duplicate archive entry '{norm}'"),
                ));
            }
            entries.push(ZipEntryMeta {
                name: norm,
                raw_name_bytes,
                flags,
                method,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
                uses_zip64_sizes,
            });
        }
        pos = next_pos;
    }

    // Require the declared file headers to consume the central directory, allowing only a
    // properly framed PKWARE digital signature (`PK\x05\x05`, §4.3.12).
    if pos != cd.len() {
        let valid_digital_sig = pos + 6 <= cd.len()
            && &cd[pos..pos + 4] == b"PK\x05\x05"
            && pos + 6 + u16::from_le_bytes([cd[pos + 4], cd[pos + 5]]) as usize == cd.len();
        if !valid_digital_sig {
            return Err(doc_err(
                doc_path,
                "uncounted or trailing bytes in ZIP central directory",
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;
    use tempfile::TempDir;

    fn default_limits() -> ExtractionLimits {
        ExtractionLimits {
            max_file_bytes: super::super::MAX_DOCUMENT_FILE_BYTES,
            max_zip_entries: super::super::MAX_ZIP_ENTRIES,
            max_entry_bytes: super::super::MAX_ENTRY_DECOMPRESSED_BYTES,
            max_total_decompressed_bytes: super::super::MAX_TOTAL_DECOMPRESSED_BYTES,
            max_output_bytes: 1024 * 1024,
        }
    }

    fn deflate_bytes(data: &[u8]) -> Vec<u8> {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    struct RawEntry<'a> {
        cd_name: &'a [u8],
        lfh_name: &'a [u8],
        flags: u16,
        lfh_flags: u16,
        method: u16,
        lfh_method: u16,
        crc32: u32,
        comp: Vec<u8>,
        uncomp_len: u32,
        lfh_extra: Vec<u8>,
        data_descriptor: Vec<u8>,
    }

    impl<'a> RawEntry<'a> {
        fn deflated(name: &'a [u8], plain: &[u8]) -> Self {
            Self {
                cd_name: name,
                lfh_name: name,
                flags: 0,
                lfh_flags: 0,
                method: 8,
                lfh_method: 8,
                crc32: crc32fast::hash(plain),
                comp: deflate_bytes(plain),
                uncomp_len: plain.len() as u32,
                lfh_extra: Vec::new(),
                data_descriptor: Vec::new(),
            }
        }
    }

    fn build_raw_zip(
        entries: &[RawEntry<'_>],
        declared_count: Option<u16>,
        cd_suffix: &[u8],
        comment: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for e in entries {
            let offset = out.len() as u32;
            let (lfh_crc, lfh_comp, lfh_uncomp) = if (e.lfh_flags & 0x0008) != 0 {
                (0u32, 0u32, 0u32)
            } else {
                (e.crc32, e.comp.len() as u32, e.uncomp_len)
            };
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&e.lfh_flags.to_le_bytes());
            out.extend_from_slice(&e.lfh_method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&lfh_crc.to_le_bytes());
            out.extend_from_slice(&lfh_comp.to_le_bytes());
            out.extend_from_slice(&lfh_uncomp.to_le_bytes());
            out.extend_from_slice(&(e.lfh_name.len() as u16).to_le_bytes());
            out.extend_from_slice(&(e.lfh_extra.len() as u16).to_le_bytes());
            out.extend_from_slice(e.lfh_name);
            out.extend_from_slice(&e.lfh_extra);
            out.extend_from_slice(&e.comp);
            out.extend_from_slice(&e.data_descriptor);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&e.flags.to_le_bytes());
            cd.extend_from_slice(&e.method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&e.crc32.to_le_bytes());
            cd.extend_from_slice(&(e.comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&e.uncomp_len.to_le_bytes());
            cd.extend_from_slice(&(e.cd_name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(e.cd_name);
        }
        cd.extend_from_slice(cd_suffix);

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = declared_count.unwrap_or(entries.len() as u16);
        out.extend_from_slice(&cd);

        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        out.extend_from_slice(comment);
        out
    }

    #[test]
    fn enforces_compressed_entry_and_total_budgets() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("comp.zip");
        // Incompressible pseudo-random bytes so compressed size > uncompressed size.
        let mut payload = Vec::with_capacity(60);
        let mut x = 0x1234_5678u32;
        for _ in 0..60 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            payload.push((x >> 24) as u8);
        }
        let e1 = RawEntry::deflated(b"a.xml", &payload);
        let e2 = RawEntry::deflated(b"b.xml", &payload);
        assert!(e1.comp.len() > 60);
        std::fs::write(&path, build_raw_zip(&[e1, e2], None, &[], &[])).unwrap();

        // Per-entry compressed cap rejects even though uncompressed size fits.
        let mut limits = default_limits();
        limits.max_entry_bytes = 60;
        let mut zip = BoundedZip::open(&path, limits).unwrap();
        let err = zip.read_entry_optional(&path, "a.xml").unwrap_err();
        assert!(err.to_string().contains("compressed size"), "{err}");

        // Cumulative compressed cap rejects second entry even when total uncompressed would fit.
        let mut limits2 = default_limits();
        limits2.max_entry_bytes = 100;
        limits2.max_total_decompressed_bytes = 120;
        let mut zip2 = BoundedZip::open(&path, limits2).unwrap();
        assert!(zip2.read_entry_optional(&path, "a.xml").unwrap().is_some());
        let err2 = zip2.read_entry_optional(&path, "b.xml").unwrap_err();
        assert!(err2.to_string().contains("compressed size"), "{err2}");

        // Failed reads still charge the cumulative compressed budget when the reader is reused.
        let bad_crc_path = dir.path().join("bad-crc-comp.zip");
        let mut e_bad = RawEntry::deflated(b"a.xml", &payload);
        e_bad.crc32 ^= 0xFFFF_FFFF;
        let e_good = RawEntry::deflated(b"b.xml", &payload);
        std::fs::write(
            &bad_crc_path,
            build_raw_zip(&[e_bad, e_good], None, &[], &[]),
        )
        .unwrap();
        let mut zip3 = BoundedZip::open(&bad_crc_path, limits2).unwrap();
        assert!(zip3.read_entry_optional(&bad_crc_path, "a.xml").is_err());
        let err3 = zip3
            .read_entry_optional(&bad_crc_path, "b.xml")
            .unwrap_err();
        assert!(err3.to_string().contains("compressed size"), "{err3}");
    }

    #[test]
    fn rejects_trailing_unconsumed_deflate_bytes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("trailing.zip");
        let mut e = RawEntry::deflated(b"a.xml", b"hello world");
        e.comp.extend_from_slice(b"TRAILING_GARBAGE");
        std::fs::write(&path, build_raw_zip(&[e], None, &[], &[])).unwrap();

        let mut zip = BoundedZip::open(&path, default_limits()).unwrap();
        let err = zip.read_entry_optional(&path, "a.xml").unwrap_err();
        assert!(err.to_string().contains("unconsumed compressed"), "{err}");
    }

    #[test]
    fn rejects_uncounted_central_directory_entries_and_accepts_digital_sig() {
        let dir = TempDir::new().unwrap();
        let e1 = RawEntry::deflated(b"a.xml", b"one");
        let e2 = RawEntry::deflated(b"b.xml", b"two");

        // Declared count = 1, but central directory contains 2 headers.
        let bad = dir.path().join("uncounted.zip");
        std::fs::write(&bad, build_raw_zip(&[e1, e2], Some(1), &[], &[])).unwrap();
        let err = BoundedZip::open(&bad, default_limits())
            .err()
            .expect("must reject uncounted central directory headers");
        assert!(err.to_string().contains("uncounted"), "{err}");

        // Properly framed optional PKWARE digital signature (`PK\x05\x05`) is accepted.
        let sig_path = dir.path().join("signed.zip");
        let e_ok = RawEntry::deflated(b"a.xml", b"one");
        let sig = b"PK\x05\x05\x04\x00SIGN";
        std::fs::write(&sig_path, build_raw_zip(&[e_ok], None, sig, &[])).unwrap();
        let mut zip = BoundedZip::open(&sig_path, default_limits()).unwrap();
        assert_eq!(
            zip.read_entry_optional(&sig_path, "a.xml")
                .unwrap()
                .unwrap(),
            b"one"
        );
    }

    #[test]
    fn validates_local_header_and_data_descriptors() {
        let dir = TempDir::new().unwrap();

        // Mismatched local filename is rejected.
        let bad_name = dir.path().join("bad-name.zip");
        let mut e = RawEntry::deflated(b"a.xml", b"hello");
        e.lfh_name = b"b.xml";
        std::fs::write(&bad_name, build_raw_zip(&[e], None, &[], &[])).unwrap();
        let mut zip = BoundedZip::open(&bad_name, default_limits()).unwrap();
        assert!(zip.read_entry_optional(&bad_name, "a.xml").is_err());

        // Missing data descriptor when bit 3 is set is rejected.
        let missing_dd = dir.path().join("missing-dd.zip");
        let mut e_dd = RawEntry::deflated(b"a.xml", b"streamed");
        e_dd.flags = 0x0008;
        e_dd.lfh_flags = 0x0008;
        std::fs::write(&missing_dd, build_raw_zip(&[e_dd], None, &[], &[])).unwrap();
        let mut zip_dd = BoundedZip::open(&missing_dd, default_limits()).unwrap();
        assert!(zip_dd.read_entry_optional(&missing_dd, "a.xml").is_err());

        // Valid ZIP64 streamed entry with 64-bit data descriptor passes.
        let ok_dd = dir.path().join("ok-dd64.zip");
        let mut e_ok = RawEntry::deflated(b"a.xml", b"streamed zip64");
        e_ok.flags = 0x0008;
        e_ok.lfh_flags = 0x0008;
        e_ok.lfh_extra.extend_from_slice(&0x0001u16.to_le_bytes());
        e_ok.lfh_extra.extend_from_slice(&16u16.to_le_bytes());
        e_ok.lfh_extra.extend_from_slice(&0u64.to_le_bytes());
        e_ok.lfh_extra.extend_from_slice(&0u64.to_le_bytes());
        e_ok.data_descriptor.extend_from_slice(b"PK\x07\x08");
        e_ok.data_descriptor
            .extend_from_slice(&e_ok.crc32.to_le_bytes());
        e_ok.data_descriptor
            .extend_from_slice(&(e_ok.comp.len() as u64).to_le_bytes());
        e_ok.data_descriptor
            .extend_from_slice(&(e_ok.uncomp_len as u64).to_le_bytes());
        std::fs::write(&ok_dd, build_raw_zip(&[e_ok], None, &[], &[])).unwrap();
        let mut zip_ok = BoundedZip::open(&ok_dd, default_limits()).unwrap();
        assert_eq!(
            zip_ok
                .read_entry_optional(&ok_dd, "a.xml")
                .unwrap()
                .unwrap(),
            b"streamed zip64"
        );

        // Streamed ZIP64 local header with 0xFFFFFFFF 32-bit sentinels and (0, 0) ZIP64 extra
        // (Python 3.14 zipfile writer style) also passes validation against the 64-bit descriptor.
        let ok_dd_sentinel = dir.path().join("ok-dd64-sentinel.zip");
        let mut bytes = std::fs::read(&ok_dd).unwrap();
        bytes[18..22].copy_from_slice(&u32::MAX.to_le_bytes());
        bytes[22..26].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&ok_dd_sentinel, bytes).unwrap();
        let mut zip_sentinel = BoundedZip::open(&ok_dd_sentinel, default_limits()).unwrap();
        assert_eq!(
            zip_sentinel
                .read_entry_optional(&ok_dd_sentinel, "a.xml")
                .unwrap()
                .unwrap(),
            b"streamed zip64"
        );
    }

    #[test]
    fn rejects_duplicate_names_and_excludes_directory_markers() {
        let dir = TempDir::new().unwrap();

        let dup_path = dir.path().join("dup.zip");
        let e1 = RawEntry::deflated(b"word/header1.xml", b"first");
        let e2 = RawEntry::deflated(b"word/header1.xml", b"second");
        std::fs::write(&dup_path, build_raw_zip(&[e1, e2], None, &[], &[])).unwrap();
        let err = BoundedZip::open(&dup_path, default_limits())
            .err()
            .expect("must reject duplicate entry names");
        assert!(err.to_string().contains("duplicate archive entry"), "{err}");

        let with_dir = dir.path().join("with-dir.zip");
        let dir_marker = RawEntry::deflated(b"word/", b"");
        let file = RawEntry::deflated(b"word/document.xml", b"ok");
        std::fs::write(
            &with_dir,
            build_raw_zip(&[dir_marker, file], None, &[], &[]),
        )
        .unwrap();
        let zip = BoundedZip::open(&with_dir, default_limits()).unwrap();
        assert_eq!(zip.entry_names(), vec!["word/document.xml".to_string()]);
    }

    #[test]
    fn ignores_eocd_shaped_decoy_inside_zip_comment() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("comment-decoy.zip");
        let e = RawEntry::deflated(b"a.xml", b"real body");

        // Build a comment containing an EOCD-shaped byte sequence whose comment_len reaches EOF.
        let mut decoy_comment = b"prefix ".to_vec();
        decoy_comment.extend_from_slice(b"PK\x05\x06");
        decoy_comment.extend_from_slice(&0u16.to_le_bytes()); // disk
        decoy_comment.extend_from_slice(&0u16.to_le_bytes()); // cd_disk
        decoy_comment.extend_from_slice(&1u16.to_le_bytes()); // entries
        decoy_comment.extend_from_slice(&1u16.to_le_bytes());
        decoy_comment.extend_from_slice(&999u32.to_le_bytes()); // bogus cd_size
        decoy_comment.extend_from_slice(&0u32.to_le_bytes()); // bogus cd_offset
        decoy_comment.extend_from_slice(&4u16.to_le_bytes()); // matches "tail"
        decoy_comment.extend_from_slice(b"tail");

        std::fs::write(&path, build_raw_zip(&[e], None, &[], &decoy_comment)).unwrap();
        let mut zip = BoundedZip::open(&path, default_limits()).unwrap();
        assert_eq!(
            zip.read_entry_optional(&path, "a.xml").unwrap().unwrap(),
            b"real body"
        );

        // A comment decoy whose `cd_offset` points at `PK\x01\x02` and reaches its own offset,
        // but whose `cd_size` is smaller than `entry_count * 46`, must not trigger ambiguity.
        let path2 = dir.path().join("comment-decoy-short-cd.zip");
        let e2 = RawEntry::deflated(b"a.xml", b"real body 2");
        let base_no_comment = build_raw_zip(&[e2], None, &[], &[]);
        let real_eocd_offset = base_no_comment.len() - 22;
        let real_cd_offset = u32::from_le_bytes(
            base_no_comment[real_eocd_offset + 16..real_eocd_offset + 20]
                .try_into()
                .unwrap(),
        );
        let decoy_offset = base_no_comment.len() as u32;
        let fake_cd_size = decoy_offset - real_cd_offset;
        assert!((46..10 * 46).contains(&fake_cd_size));
        let mut short_cd_comment = Vec::new();
        short_cd_comment.extend_from_slice(b"PK\x05\x06");
        short_cd_comment.extend_from_slice(&0u16.to_le_bytes());
        short_cd_comment.extend_from_slice(&0u16.to_le_bytes());
        short_cd_comment.extend_from_slice(&10u16.to_le_bytes());
        short_cd_comment.extend_from_slice(&10u16.to_le_bytes());
        short_cd_comment.extend_from_slice(&fake_cd_size.to_le_bytes());
        short_cd_comment.extend_from_slice(&real_cd_offset.to_le_bytes());
        short_cd_comment.extend_from_slice(&0u16.to_le_bytes());
        let mut with_decoy = base_no_comment;
        with_decoy[real_eocd_offset + 20..real_eocd_offset + 22]
            .copy_from_slice(&(short_cd_comment.len() as u16).to_le_bytes());
        with_decoy.extend_from_slice(&short_cd_comment);
        std::fs::write(&path2, with_decoy).unwrap();
        let mut zip2 = BoundedZip::open(&path2, default_limits()).unwrap();
        assert_eq!(
            zip2.read_entry_optional(&path2, "a.xml").unwrap().unwrap(),
            b"real body 2"
        );
    }
}
