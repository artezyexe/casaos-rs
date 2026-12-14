//! Filesystem primitives: listing, copy/move, archives, thumbnails.
//!
//! Behaviour intentionally matches `pkg/utils/file` of the Go service where it
//! matters for API compatibility (`.temp` chunk uploads, common-prefix archive
//! names, mounted-path protection, ...).

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Local};
use walkdir::WalkDir;

use crate::models::PathInfo;

pub fn read_dir(path: &Path) -> io::Result<Vec<PathInfo>> {
    if path.as_os_str().is_empty() {
        return Ok(vec![PathInfo {
            name: "DATA".to_string(),
            path: "/DATA/".to_string(),
            is_dir: true,
            date: Local::now(),
            size: 0,
        }]);
    }

    // `/var/lib/casaos` style symlinked roots: keep the requested path in the
    // response like the Go service does, but resolve the entry type.
    let mut out = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "skipping unreadable entry");
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = path.join(&name);
        let link_meta = entry.metadata();
        let meta = match fs::metadata(&full) {
            Ok(m) => m,
            Err(_) => match link_meta {
                Ok(m) => m,
                Err(_) => continue,
            },
        };
        let modified: DateTime<Local> = meta
            .modified()
            .map(DateTime::<Local>::from)
            .unwrap_or_else(|_| Local::now());
        out.push(PathInfo {
            name,
            path: full.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            date: modified,
            size: meta.len() as i64,
        });
    }
    Ok(out)
}

/// Decode the octal escapes used by `/proc/mounts` (`\040` for space, ...).
fn unescape_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&field[i + 1..i + 4], 8) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct MountEntry {
    pub source: String,
    pub mount_point: String,
    pub fstype: String,
}

pub fn mount_entries() -> Vec<MountEntry> {
    let mut out = Vec::new();
    let content = match fs::read_to_string("/proc/mounts") {
        Ok(c) => c,
        Err(_) => return out,
    };
    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        out.push(MountEntry {
            source: unescape_mount_field(parts[0]),
            mount_point: unescape_mount_field(parts[1]),
            fstype: parts[2].to_string(),
        });
    }
    out
}

pub fn is_mounted(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let needle = path.trim_end_matches('/');
    mount_entries()
        .iter()
        .any(|m| m.mount_point.trim_end_matches('/') == needle)
}

pub fn dir_size(path: &Path) -> io::Result<u64> {
    let meta = fs::metadata(path)?;
    if meta.is_file() {
        return Ok(meta.len());
    }
    let mut total: u64 = 0;
    for entry in WalkDir::new(path).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.file_type().is_file() {
            if let Ok(m) = entry.metadata() {
                total = total.saturating_add(m.len());
            }
        }
    }
    Ok(total)
}

pub fn count_entries(path: &Path) -> io::Result<usize> {
    Ok(fs::read_dir(path)?.count())
}

pub fn copy_path(
    src: &Path,
    to_dir: &Path,
    style: &str,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid source path"))?;
    let dest = to_dir.join(name);

    if dest.exists() {
        if style == "skip" {
            return Ok(());
        }
        if dest.is_dir() {
            fs::remove_dir_all(&dest)?;
        } else {
            fs::remove_file(&dest)?;
        }
    }

    copy_recursive(src, &dest, progress)
}

fn copy_recursive(src: &Path, dest: &Path, progress: &mut dyn FnMut(u64)) -> io::Result<()> {
    let meta = fs::metadata(src)?;
    if meta.is_dir() {
        fs::create_dir_all(dest)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dest.join(entry.file_name()), progress)?;
        }
        Ok(())
    } else {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut reader = BufReader::new(File::open(src)?);
        let mut writer = BufWriter::new(File::create(dest)?);
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            progress(n as u64);
        }
        writer.flush()?;
        let perm = meta.permissions();
        let _ = fs::set_permissions(dest, perm);
        Ok(())
    }
}

pub fn move_path(
    src: &Path,
    to_dir: &Path,
    style: &str,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid source path"))?;
    let dest = to_dir.join(name);
    if dest.exists() {
        if style == "skip" {
            return Ok(());
        }
        if dest.is_dir() {
            fs::remove_dir_all(&dest)?;
        } else {
            fs::remove_file(&dest)?;
        }
    }
    match fs::rename(src, &dest) {
        Ok(()) => {
            if let Ok(size) = dir_size(&dest) {
                progress(size);
            }
            Ok(())
        }
        Err(_) => {
            copy_recursive(src, &dest, progress)?;
            let meta = fs::symlink_metadata(src)?;
            if meta.is_dir() {
                fs::remove_dir_all(src)?;
            } else {
                fs::remove_file(src)?;
            }
            Ok(())
        }
    }
}

pub fn remove_path(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Longest common ancestor directory of the given paths (component-wise, not
/// a naive string prefix like Go's `CommonPrefix` — this avoids `b1`/`b2`
/// being mangled into `b`).
pub fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut iter = paths.iter();
    let first = iter.next()?;
    let mut common: Vec<Component> = first.parent()?.components().collect();
    for path in iter {
        let comps: Vec<Component> = path.parent()?.components().collect();
        let mut len = common.len().min(comps.len());
        let mut i = 0;
        while i < len && common[i] == comps[i] {
            i += 1;
        }
        len = i;
        common.truncate(len);
        if common.is_empty() {
            break;
        }
    }
    if common.is_empty() {
        None
    } else {
        let mut path = PathBuf::new();
        for component in &common {
            path.push(component.as_os_str());
        }
        Some(path)
    }
}

pub fn archive_extension(format: &str) -> Option<&'static str> {
    match format {
        "" | "zip" => Some(".zip"),
        "tar" => Some(".tar"),
        "targz" => Some(".tar.gz"),
        _ => None,
    }
}

pub fn create_archive(files: &[PathBuf], format: &str, out: &Path) -> io::Result<()> {
    let base = common_parent(files)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no common parent"))?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }

    match format {
        "" | "zip" => {
            let file = File::create(out)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o644);
            for root in files {
                for entry in WalkDir::new(root).follow_links(false) {
                    let entry = entry?;
                    let path = entry.path();
                    let rel = path.strip_prefix(&base).unwrap_or(path);
                    let name = rel.to_string_lossy().replace('\\', "/");
                    if name.is_empty() {
                        continue;
                    }
                    if entry.file_type().is_dir() {
                        zip.add_directory(format!("{name}/"), zip::write::FileOptions::default())?;
                    } else if entry.file_type().is_file() {
                        zip.start_file(name, options)?;
                        let mut f = File::open(path)?;
                        io::copy(&mut f, &mut zip)?;
                    }
                }
            }
            zip.finish()?;
        }
        "tar" => {
            let file = File::create(out)?;
            let mut builder = tar::Builder::new(file);
            for root in files {
                let rel = root.strip_prefix(&base).unwrap_or(root);
                builder.append_path_with_name(root, rel)?;
            }
            builder.finish()?;
        }
        "targz" => {
            let file = File::create(out)?;
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(encoder);
            for root in files {
                let rel = root.strip_prefix(&base).unwrap_or(root);
                builder.append_path_with_name(root, rel)?;
            }
            builder.finish()?;
            builder.into_inner()?.finish()?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "format not implemented",
            ))
        }
    }
    Ok(())
}

pub fn extract_archive(src: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    let name = src.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".zip") {
        let file = File::open(src)?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            let rel = match entry.enclosed_name() {
                Some(p) => p.to_path_buf(),
                None => continue,
            };
            let out = dest.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&out)?;
            } else {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut f = File::create(&out)?;
                io::copy(&mut entry, &mut f)?;
                #[cfg(unix)]
                if let Some(mode) = entry.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&out, fs::Permissions::from_mode(mode));
                }
            }
        }
        Ok(())
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let file = File::open(src)?;
        let decoder = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        archive.unpack(dest)?;
        Ok(())
    } else if name.ends_with(".tar") {
        let file = File::open(src)?;
        let mut archive = tar::Archive::new(file);
        archive.unpack(dest)?;
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "archive format not supported",
        ))
    }
}

pub fn thumbnail(path: &Path, width: u32) -> anyhow::Result<Vec<u8>> {
    let img = image::open(path)?;
    let thumb = img.thumbnail(width, u32::MAX);
    let mut cursor = std::io::Cursor::new(Vec::new());
    thumb.write_to(&mut cursor, image::ImageOutputFormat::Png)?;
    Ok(cursor.into_inner())
}

pub fn tail_file(path: &Path, lines: usize) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let window: u64 = 512 * 1024;
    let start = len.saturating_sub(window);
    file.seek(io::SeekFrom::Start(start))?;
    let mut buf = String::new();
    file.take(window).read_to_string(&mut buf)?;
    let mut collected: Vec<&str> = buf.lines().collect();
    if start > 0 && collected.len() > 1 {
        collected.remove(0); // partial first line
    }
    if collected.len() > lines {
        collected = collected.split_off(collected.len() - lines);
    }
    Ok(collected.join("\n"))
}

/// MD5 of the *filename*, used by CasaOS to name chunk-upload temp folders.
pub fn chunk_hash(filename: &str) -> String {
    format!("{:x}", md5::compute(filename.as_bytes()))
}

pub fn unique_archive_name(common: Option<&Path>, ext: &str) -> String {
    let base = common
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    format!("_{base}{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("casaos-rs-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn formats_map_to_extensions() {
        assert_eq!(archive_extension(""), Some(".zip"));
        assert_eq!(archive_extension("zip"), Some(".zip"));
        assert_eq!(archive_extension("tar"), Some(".tar"));
        assert_eq!(archive_extension("targz"), Some(".tar.gz"));
        assert_eq!(archive_extension("rar"), None);
    }

    #[test]
    fn common_parent_is_shared_directory() {
        let paths = vec![
            PathBuf::from("/DATA/Photos/a.jpg"),
            PathBuf::from("/DATA/Photos/nested/b.jpg"),
        ];
        let base = common_parent(&paths).unwrap();
        assert_eq!(base, PathBuf::from("/DATA/Photos"));
        assert_eq!(unique_archive_name(Some(&base), ".zip"), "_Photos.zip");
        assert_eq!(
            unique_archive_name(Some(Path::new("/")), ".tar"),
            "_download.tar"
        );
    }

    #[test]
    fn chunk_hash_is_stable_md5() {
        let hash = chunk_hash("movie.mkv");
        assert_eq!(hash.len(), 32);
        assert_eq!(hash, chunk_hash("movie.mkv"));
        assert_ne!(hash, chunk_hash("movie2.mkv"));
        // md5("movie.mkv") is stable across runs
        assert_eq!(hash, format!("{:x}", md5::compute(b"movie.mkv")));
    }

    #[test]
    fn zip_roundtrip() {
        let dir = scratch("zip");
        let file = dir.join("hello.txt");
        fs::write(&file, b"hello casaos").unwrap();
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("nested.txt"), b"nested").unwrap();

        let out = dir.join("out.zip");
        create_archive(&[file.clone(), sub.clone()], "zip", &out).unwrap();
        assert!(out.metadata().unwrap().len() > 0);

        let dest = dir.join("extracted");
        extract_archive(&out, &dest).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("hello.txt")).unwrap(),
            "hello casaos"
        );
        assert_eq!(
            fs::read_to_string(dest.join("sub/nested.txt")).unwrap(),
            "nested"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_gz_roundtrip_and_size() {
        let dir = scratch("targz");
        let file = dir.join("a.bin");
        fs::write(&file, vec![7u8; 2048]).unwrap();
        let out = dir.join("out.tar.gz");
        create_archive(std::slice::from_ref(&file), "targz", &out).unwrap();
        assert!(dir_size(&dir).unwrap() >= 2048);
        assert_eq!(count_entries(&dir).unwrap(), 2);
        let dest = dir.join("unpacked");
        extract_archive(&out, &dest).unwrap();
        assert_eq!(fs::read(dest.join("a.bin")).unwrap().len(), 2048);
        let _ = fs::remove_dir_all(&dir);
    }
}
