//! A deterministic ustar writer: regular files only, mode 0644, owner 0, mtime 0.

use std::io::Write;

use anyhow::{Context, Result, bail};

const BLOCK: usize = 512;
const NAME_LEN: usize = 100;
const PREFIX_LEN: usize = 155;
const PREFIX_OFFSET: usize = 345;
const CHECKSUM_OFFSET: usize = 148;
const CHECKSUM_LEN: usize = 8;

/// Writes `entries` as `(path, contents)` into a tar stream, in the order given.
///
/// # Errors
///
/// Fails when a path does not fit the ustar name fields or the writer fails.
pub fn write(out: &mut impl Write, entries: &[(String, Vec<u8>)]) -> Result<()> {
    for (path, contents) in entries {
        out.write_all(&header(path, contents.len())?)?;
        out.write_all(contents)?;
        let padding = (BLOCK - contents.len() % BLOCK) % BLOCK;
        out.write_all(&vec![0; padding])?;
    }
    out.write_all(&[0; 2 * BLOCK])?;
    Ok(())
}

fn header(path: &str, size: usize) -> Result<[u8; BLOCK]> {
    let (prefix, name) = split_path(path)?;
    let mut block = [0_u8; BLOCK];
    put(&mut block, 0, name.as_bytes())?;
    put(&mut block, 100, b"0000644\0")?;
    put(&mut block, 108, b"0000000\0")?;
    put(&mut block, 116, b"0000000\0")?;
    put(&mut block, 124, format!("{size:011o}\0").as_bytes())?;
    put(&mut block, 136, b"00000000000\0")?;
    put(&mut block, CHECKSUM_OFFSET, &[b' '; CHECKSUM_LEN])?;
    put(&mut block, 156, b"0")?;
    put(&mut block, 257, b"ustar\0")?;
    put(&mut block, 263, b"00")?;
    put(&mut block, PREFIX_OFFSET, prefix.as_bytes())?;
    let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
    put(
        &mut block,
        CHECKSUM_OFFSET,
        format!("{sum:06o}\0 ").as_bytes(),
    )?;
    Ok(block)
}

fn split_path(path: &str) -> Result<(&str, &str)> {
    if path.len() <= NAME_LEN {
        return Ok(("", path));
    }
    for (index, _) in path.match_indices('/') {
        let (prefix, rest) = path.split_at(index);
        let name = rest.trim_start_matches('/');
        if prefix.len() <= PREFIX_LEN && name.len() <= NAME_LEN && !name.is_empty() {
            return Ok((prefix, name));
        }
    }
    bail!("`{path}` is too long for a tar entry")
}

fn put(block: &mut [u8; BLOCK], offset: usize, bytes: &[u8]) -> Result<()> {
    block
        .get_mut(offset..offset + bytes.len())
        .context("tar header field out of range")?
        .copy_from_slice(bytes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn system_tar_lists_and_extracts_what_was_written() -> Result<()> {
        let long = format!("bundle/{}/{}.json", "d".repeat(80), "f".repeat(60));
        let entries = vec![
            ("bundle/a.txt".to_owned(), b"hello\n".to_vec()),
            (long.clone(), vec![b'x'; BLOCK + 1]),
        ];
        let directory = tempfile::tempdir()?;
        let archive = directory.path().join("out.tar");
        let mut bytes = Vec::new();
        write(&mut bytes, &entries)?;
        std::fs::write(&archive, &bytes)?;
        let extract = directory.path().join("x");
        std::fs::create_dir(&extract)?;
        let status = Command::new("tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract)
            .status()?;
        assert!(status.success());
        assert_eq!(std::fs::read(extract.join("bundle/a.txt"))?, b"hello\n");
        assert_eq!(std::fs::read(extract.join(&long))?.len(), BLOCK + 1);
        Ok(())
    }

    #[test]
    fn the_same_entries_give_the_same_bytes() -> Result<()> {
        let entries = vec![("a".to_owned(), b"1".to_vec())];
        let (mut first, mut second) = (Vec::new(), Vec::new());
        write(&mut first, &entries)?;
        write(&mut second, &entries)?;
        assert_eq!(first, second);
        assert_eq!(first.len(), 4 * BLOCK);
        Ok(())
    }

    #[test]
    fn a_name_without_a_fitting_split_is_rejected() {
        assert!(split_path(&"n".repeat(NAME_LEN + 1)).is_err());
        assert!(split_path(&format!("{}/x", "p".repeat(PREFIX_LEN + 1))).is_err());
    }
}
