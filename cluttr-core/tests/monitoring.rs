use cluttr_core::watcher::{DirectoryWatcher, EventKind, WatcherConfig};
use std::{
    fs,
    time::{Duration, SystemTime},
};

#[test]
fn independent_roots_ignore_baseline_links_and_outputs_and_allow_repeated_names() {
    let root = std::env::temp_dir().join(format!(
        "cluttr-monitor-{}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let flat = root.join("flat");
    let tree = root.join("tree");
    let output = tree.join("sorted");
    fs::create_dir_all(&output).unwrap();
    fs::create_dir_all(flat.join("child")).unwrap();
    fs::write(tree.join("baseline.txt"), "existing").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&tree, tree.join("link")).unwrap();
    let mut watcher = DirectoryWatcher::new(WatcherConfig {
        debounce_window: Duration::ZERO,
        dedup_ttl: Duration::ZERO,
        ..Default::default()
    });
    watcher.watch(flat.clone()).unwrap();
    watcher
        .watch_tree(tree.clone(), vec![output.clone()])
        .unwrap();
    assert!(watcher.poll().unwrap().is_empty());
    fs::create_dir_all(tree.join("new/deep")).unwrap();
    fs::write(tree.join("new/deep/in.txt"), "match").unwrap();
    fs::write(output.join("already.txt"), "ignored").unwrap();
    fs::write(flat.join("child/ignore.txt"), "ignored").unwrap();
    fs::write(flat.join("in.txt"), "match").unwrap();
    let events = watcher.poll().unwrap();
    assert_eq!(events.len(), 2);
    for path in [tree.join("new/deep/in.txt"), flat.join("in.txt")] {
        assert!(
            events
                .iter()
                .any(|e| e.path == path && e.kind == EventKind::Created)
        );
    }
    fs::remove_file(flat.join("in.txt")).unwrap();
    assert_eq!(watcher.poll().unwrap()[0].kind, EventKind::Removed);
    fs::write(flat.join("in.txt"), "second arrival").unwrap();
    assert_eq!(watcher.poll().unwrap()[0].kind, EventKind::Created);
    fs::write(tree.join("baseline.txt"), "updated content").unwrap();
    assert_eq!(watcher.poll().unwrap()[0].kind, EventKind::Modified);
    watcher.unwatch(&tree);
    fs::write(tree.join("after.txt"), "ignored").unwrap();
    assert!(watcher.poll().unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}
