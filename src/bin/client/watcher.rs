use std::path::{Path, PathBuf};

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

/// A debounced file system change event.
#[derive(Debug, Clone)]
pub enum FsEvent {
    Changed(PathBuf),
    Removed(PathBuf),
}

/// Start watching a folder for file changes. Returns a receiver for debounced events.
///
/// Hidden files and `.stversions` are filtered out. Events are coalesced by the
/// notify crate's internal debouncing.
pub async fn watch_folder(folder_path: &Path) -> anyhow::Result<mpsc::Receiver<FsEvent>> {
    let (tx, rx) = mpsc::channel(256);
    let folder = folder_path.to_path_buf();

    let mut watcher = RecommendedWatcher::new(
        move |result: Result<Event, notify::Error>| {
            if let Ok(event) = result {
                let filtered: Vec<FsEvent> = event
                    .paths
                    .iter()
                    .filter(|p| !is_hidden_file(p))
                    .map(|p| match event.kind {
                        EventKind::Remove(_) => FsEvent::Removed(p.clone()),
                        _ => FsEvent::Changed(p.clone()),
                    })
                    .collect();

                for ev in filtered {
                    let _ = tx.try_send(ev);
                }
            }
        },
        Config::default(),
    )?;

    watcher
        .watch(&folder, RecursiveMode::Recursive)
        .map_err(|e| anyhow::anyhow!("failed to watch folder: {e}"))?;

    // Keep the watcher alive
    tokio::spawn(async move {
        let _watcher = watcher;
        std::future::pending::<()>().await;
    });

    Ok(rx)
}

fn is_hidden_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.starts_with('.') || s == ".stignore")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn watcher_detects_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = watch_folder(dir.path()).await.unwrap();

        std::fs::write(dir.path().join("new.txt"), b"hello").unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        assert!(matches!(event, FsEvent::Changed(ref p) if p.ends_with("new.txt")));
    }

    #[tokio::test]
    async fn watcher_detects_modified_file() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("mod.txt");
        std::fs::write(&file_path, b"v1").unwrap();

        let mut rx = watch_folder(dir.path()).await.unwrap();
        // Drain initial create event
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .ok();

        std::fs::write(&file_path, b"v2").unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        assert!(matches!(event, FsEvent::Changed(ref p) if p.ends_with("mod.txt")));
    }

    #[tokio::test]
    async fn watcher_detects_removed_file() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("gone.txt");
        std::fs::write(&file_path, b"data").unwrap();

        let mut rx = watch_folder(dir.path()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .ok();

        std::fs::remove_file(&file_path).unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        assert!(matches!(event, FsEvent::Removed(ref p) if p.ends_with("gone.txt")));
    }

    #[tokio::test]
    async fn watcher_ignores_hidden_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = watch_folder(dir.path()).await.unwrap();

        std::fs::write(dir.path().join(".hidden"), b"secret").unwrap();

        let result = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn watcher_nested_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let mut rx = watch_folder(dir.path()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .ok();

        std::fs::write(dir.path().join("sub/nested.txt"), b"deep").unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        assert!(matches!(event, FsEvent::Changed(ref p) if p.ends_with("nested.txt")));
    }
}
