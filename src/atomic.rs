//! temp -> rename atomic writes for state files. A reader sees either the old
//! file or the new one, never a half-written one.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let base = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".into());
    let mut last = None;
    for attempt in 0..16 {
        let tmp = parent.join(format!(
            ".{base}.tmp-{}-{}-{attempt}",
            std::process::id(),
            nanos()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(mut f) => {
                let r = (|| {
                    f.write_all(data)?;
                    f.sync_all()?;
                    fs::rename(&tmp, path)
                })();
                if let Err(e) = r {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.expect("temp name kept colliding"))
}

pub fn write_str(path: &Path, s: &str) -> std::io::Result<()> {
    write(path, s.as_bytes())
}

/// Move a path into a sibling `.trash` directory, then let the caller delete it
/// outside any lock. Rename is atomic on the same filesystem.
pub fn trash_move(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let trash = parent.join(".trash");
    fs::create_dir_all(&trash).ok()?;
    let name = path.file_name()?.to_string_lossy();
    let dest = trash.join(format!("{name}-{}-{}", std::process::id(), nanos()));
    fs::rename(path, &dest).ok().map(|_| dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_replaces_content_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join("yt-dev-atomic-test");
        let _ = fs::remove_dir_all(&dir);
        let f = dir.join("state.json");
        write_str(&f, "one").unwrap();
        write_str(&f, "two").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "two");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "留下了临时文件");
        let _ = fs::remove_dir_all(&dir);
    }
}
