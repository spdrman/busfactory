use std::io::{self, Read};

use sha2::{Digest, Sha256};

use super::{invalid, EntryKind, LuggageManifest};
use crate::error::DepotError;

pub enum Segment {
    Inline(Vec<u8>),
    Object { sha256: String, len: u64 },
}

pub fn verify(frame: impl Read, sha256: &str, max_bytes: u64) -> Result<u64, DepotError> {
    const WINDOW_LOG_MAX: u32 = 23;
    let corrupt = |e: io::Error| invalid(format!("the object {sha256} cannot be read: {e}"));
    let mut decoder = zstd::Decoder::new(frame).map_err(corrupt)?.single_frame();
    decoder.window_log_max(WINDOW_LOG_MAX).map_err(corrupt)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = decoder.read(&mut buffer).map_err(corrupt)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max_bytes {
            return Err(invalid(format!(
                "the object {sha256} is over the luggage limit"
            )));
        }
        hash.update(&buffer[..n]);
    }
    let mut rest = decoder.finish();
    if rest.read(&mut [0u8; 1]).map_err(corrupt)? != 0 {
        return Err(invalid(format!(
            "the object {sha256} is more than one frame"
        )));
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != sha256 {
        return Err(invalid(format!(
            "the object does not have the hash {sha256}"
        )));
    }
    Ok(total)
}

pub fn plan(
    manifest: &LuggageManifest,
    mut stored_len: impl FnMut(&str) -> Result<u64, DepotError>,
) -> Result<Vec<Segment>, DepotError> {
    const BLOCK: usize = 512;
    let out = |e: io::Error| invalid(format!("making the archive: {e}"));
    let mut compressor = zstd::bulk::Compressor::new(1).map_err(out)?;
    let mut tar = tar::Builder::new(Vec::new());
    let mut segments = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    for entry in &manifest.entries {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        let mut padding = 0;
        match &entry.kind {
            EntryKind::Symlink { target } => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                header.set_size(0);
                tar.append_link(&mut header, &entry.path, target.as_str())
                    .map_err(out)?;
            }
            EntryKind::File {
                size, executable, ..
            } => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(if *executable { 0o755 } else { 0o644 });
                header.set_size(*size);
                tar.append_data(&mut header, &entry.path, io::empty())
                    .map_err(out)?;
                padding = (BLOCK - (*size as usize % BLOCK)) % BLOCK;
            }
        }
        pending.extend(std::mem::take(tar.get_mut()));
        if let EntryKind::File { sha256, .. } = &entry.kind {
            segments.push(Segment::Inline(compressor.compress(&pending).map_err(out)?));
            pending.clear();
            segments.push(Segment::Object {
                sha256: sha256.clone(),
                len: stored_len(sha256)?,
            });
            pending.resize(padding, 0);
        }
    }
    pending.resize(pending.len() + 2 * BLOCK, 0);
    segments.push(Segment::Inline(compressor.compress(&pending).map_err(out)?));
    Ok(segments)
}
