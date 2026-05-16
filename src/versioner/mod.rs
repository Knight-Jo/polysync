use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Build the version archive path: `.stversions/{name}~{timestamp}.{ms}.v`
pub fn version_path(
    original_name: &str,
    stversions_dir: &Path,
    timestamp: i64,
    ms: u32,
) -> PathBuf {
    let dt = format_timestamp(timestamp);
    let version_name = format!("{}~{}.{:03}.v", original_name, dt, ms);
    stversions_dir.join(version_name)
}

/// Format a Unix timestamp as `YYYYMMDDThhmmss` in UTC.
fn format_timestamp(ts: i64) -> String {
    let total_secs = ts;
    let days = total_secs / 86400;
    let time_of_day = total_secs % 86400;

    let hours = time_of_day / 3600;
    let minutes = (time_of_day % 3600) / 60;
    let seconds = time_of_day % 60;

    let (year, month, day) = days_to_ymd(days);

    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}",
        year, month, day, hours, minutes, seconds
    )
}

/// Convert days since Unix epoch (1970-01-01) to (year, month, day).
fn days_to_ymd(mut days: i64) -> (i64, u32, u32) {
    days += 719_468; // shift from 1970-01-01 to 0001-01-01

    let era = (if days >= 0 { days } else { days - 146_096 }) / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    (year, month as u32, day as u32)
}

/// Archive a file to `.stversions/` with a timestamped name, then prune
/// old versions beyond `keep`.
pub fn archive_version(file_path: &Path, stversions_dir: &Path, keep: u32) -> io::Result<PathBuf> {
    if !file_path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("file not found: {}", file_path.display()),
        ));
    }

    std::fs::create_dir_all(stversions_dir)?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let secs = (nanos / 1_000_000_000) as i64;
    let ms = ((nanos % 1_000_000_000) / 1_000_000) as u32;

    let name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unnamed");
    let archive_path = version_path(name, stversions_dir, secs, ms);

    std::fs::copy(file_path, &archive_path)?;
    prune_versions(name, stversions_dir, keep)?;

    Ok(archive_path)
}

fn prune_versions(original_name: &str, stversions_dir: &Path, keep: u32) -> io::Result<()> {
    let prefix = format!("{}~", original_name);
    let mut versions: Vec<PathBuf> = Vec::new();

    for entry in std::fs::read_dir(stversions_dir)? {
        let entry = entry?;
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if fname_str.starts_with(&prefix) && fname_str.ends_with(".v") {
            versions.push(entry.path());
        }
    }

    // Sort by filename descending (timestamps in YYYYMMDDThhmmss sort correctly)
    versions.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    let keep = keep as usize;
    if versions.len() > keep {
        for path in &versions[keep..] {
            std::fs::remove_file(path)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 7.1: version_path ──

    #[test]
    fn formats_version_path_correctly() {
        let dir = Path::new(".stversions");
        let path = version_path("report.txt", dir, 1767234652, 567);
        let fname = path.file_name().unwrap().to_str().unwrap();
        assert!(fname.starts_with("report.txt~"));
        assert!(fname.ends_with(".v"));
        assert_eq!(fname.len(), "report.txt~YYYYMMDDThhmmss.567.v".len());
    }

    #[test]
    fn version_path_includes_stversions_dir() {
        let dir = Path::new("/home/user/Documents/.stversions");
        let path = version_path("doc.txt", dir, 1_000_000_000, 0);
        assert_eq!(path.parent().unwrap(), dir);
    }

    // ── 7.2: archive + prune ──

    #[test]
    fn archive_creates_version_file() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("notes.txt");
        std::fs::write(&original, b"v1 content").unwrap();

        let stversions = dir.path().join(".stversions");
        let result = archive_version(&original, &stversions, 5);
        assert!(result.is_ok());
        assert!(stversions.exists());

        let archived: Vec<_> = std::fs::read_dir(&stversions)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(archived.len(), 1);
        let name = archived[0].file_name();
        let name_str = name.to_string_lossy();
        assert!(name_str.starts_with("notes.txt~"));
        assert!(name_str.ends_with(".v"));
    }

    #[test]
    fn archive_prunes_excess_versions() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("data.txt");
        std::fs::write(&original, b"content").unwrap();
        let stversions = dir.path().join(".stversions");

        for _ in 0..4 {
            archive_version(&original, &stversions, 3).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let count = std::fs::read_dir(&stversions)
            .unwrap()
            .filter_map(|e| e.ok())
            .count();
        assert_eq!(count, 3);
    }

    #[test]
    fn archive_missing_file_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nonexistent.txt");
        let stversions = dir.path().join(".stversions");
        let result = archive_version(&path, &stversions, 5);
        assert!(result.is_err());
    }
}
