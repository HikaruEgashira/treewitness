//! Generate the quality-v1 record for a tested Git revision.

use std::{ffi::OsStr, io, path::Path, process::Command};

use memchr::memchr;
pub use treewitness_core::{Backend, VerifyError, verify};
use treewitness_core::{RECORD, object_hash};

/// Return the exact record bytes, including the final newline.
/// Reads the named revision from Git without consulting working-tree contents.
pub fn record(repository: impl AsRef<Path>, revision: impl AsRef<OsStr>) -> io::Result<Vec<u8>> {
    let result = Command::new("git")
        .current_dir(repository)
        .args(["ls-tree", "-rz", "--full-tree", "--end-of-options"])
        .arg(revision)
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&result.stderr)
                .trim_end()
                .to_owned(),
        ));
    }
    let listing = canonical_listing(result.stdout)?;
    Ok(format!("quality-v1 {}\n", object_hash("blob", &listing)).into_bytes())
}

fn invalid_listing() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed git ls-tree output")
}

fn path(entry: &[u8]) -> io::Result<&[u8]> {
    let tab = memchr(b'\t', entry).ok_or_else(invalid_listing)?;
    Ok(&entry[tab + 1..])
}

fn canonical_listing(mut listing: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut offset = 0;
    let mut record_range = None;
    let mut previous = &[][..];
    let mut ordered = true;
    while offset < listing.len() {
        let end = offset + memchr(0, &listing[offset..]).ok_or_else(invalid_listing)?;
        let name = path(&listing[offset..end])?;
        if name == RECORD.as_bytes() {
            ordered &= record_range.replace(offset..end + 1).is_none();
        } else {
            ordered &= previous <= name;
            previous = name;
        }
        offset = end + 1;
    }

    if ordered {
        if let Some(range) = record_range {
            listing.drain(range);
        }
        return Ok(listing);
    }

    // Ordinary Git trees already have byte-sorted leaf paths. Noncanonical
    // tree objects still use quality-v1's defined ordering.
    let mut entries = listing
        .split_inclusive(|&byte| byte == 0)
        .map(|entry| Ok((path(&entry[..entry.len() - 1])?, entry)))
        .collect::<io::Result<Vec<_>>>()?;
    entries.retain(|(name, _)| *name != RECORD.as_bytes());
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut sorted = Vec::with_capacity(listing.len());
    for (_, entry) in entries {
        sorted.extend_from_slice(entry);
    }
    Ok(sorted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noncanonical_tree_is_byte_sorted_and_drops_record() {
        let input = b"header\tz\0header\t.github/local-runs/quality\0header\ta\xff\0header\ta\0";
        assert_eq!(
            canonical_listing(input.to_vec()).unwrap(),
            b"header\ta\0header\ta\xff\0header\tz\0"
        );
    }
}
