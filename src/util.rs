use anyhow::{Result, bail};
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use tar::Archive;

pub(crate) fn download(url: &str) -> Result<Vec<u8>> {
    // TODO: Use streaming extraction to avoid loading the entire response
    // https://docs.rs/zip/8.6.0/zip/unstable/stream/struct.ZipStreamReader.html

    let resp = ureq::get(url).call()?;
    let bytes = resp
        .into_body()
        .with_config()
        .limit(2 * 1024 * 1024 * 2024) // 2 GiB
        .read_to_vec()?;

    Ok(bytes)
}

pub fn unzip(destination: &PathBuf, bytes: Vec<u8>) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let res = archive.extract_unwrapped_root_dir(destination, zip::read::root_dir_common_filter);
    Ok(res?)
}

fn sanitize_relative_path(path: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Unsafe archive entry path: {}", path.display());
            }
        }
    }
    Ok(clean)
}

pub fn untar_gz(destination: &PathBuf, bytes: Vec<u8>) -> Result<()> {
    // First pass: check whether all entries share a single top-level directory
    let mut top_levels: HashSet<PathBuf> = HashSet::new();
    {
        let mut archive = Archive::new(GzDecoder::new(Cursor::new(&bytes)));
        for entry in archive.entries()? {
            let entry = entry?;
            let rel = sanitize_relative_path(&entry.path()?)?;
            if let Some(first) = rel.components().next() {
                top_levels.insert(PathBuf::from(first.as_os_str()));
            }
        }
    }
    let strip_prefix = top_levels.len() == 1;

    let mut archive = Archive::new(GzDecoder::new(Cursor::new(&bytes)));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let rel = sanitize_relative_path(&entry.path()?)?;
        let target_rel = if strip_prefix {
            let mut comps = rel.components();
            comps.next();
            comps.as_path().to_path_buf()
        } else {
            rel
        };
        if target_rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = destination.join(&target_rel);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            entry.unpack(&out_path)?;
        }
    }
    Ok(())
}

/// Extract a downloaded plugin archive (supports `.tar.gz` and `.zip`).
pub fn extract(destination: &PathBuf, bytes: Vec<u8>) -> Result<()> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        untar_gz(destination, bytes)
    } else {
        unzip(destination, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn extracts_tar_gz_unwrapping_root_dir() {
        let mut tar_bytes = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_bytes, Compression::default());
            let mut builder = tar::Builder::new(gz);
            let data = b"plugin data";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "my-plugin-v1/data/ships.txt", &data[..])
                .unwrap();
            let gz = builder.into_inner().unwrap();
            let _ = gz.finish().unwrap();
        }

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dest = std::env::temp_dir().join(format!("espim_test_{nanos}"));
        fs::create_dir_all(&dest).unwrap();

        extract(&dest, tar_bytes).unwrap();
        let extracted = fs::read_to_string(dest.join("data/ships.txt")).unwrap();
        assert_eq!(extracted, "plugin data");
        let _ = fs::remove_dir_all(&dest);
    }
}
