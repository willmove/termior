use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

/// Keep only distinct structural paths for one burst. A checkout can
/// overflow this budget, in which case a single full scan is cheaper.
const MAX_CHANGED_PATHS: usize = 256;

#[derive(Debug, Default, PartialEq, Eq)]
pub enum WorkspaceChanges {
    #[default]
    None,
    /// Files have new contents. Editor and VCS still need invalidation.
    Contents,
    Paths(BTreeSet<PathBuf>),
    Full,
}

impl WorkspaceChanges {
    fn changes_rules(path: &Path) -> bool {
        path.file_name().is_some_and(|n| {
            n.eq_ignore_ascii_case(".gitignore")
                || n.eq_ignore_ascii_case(".ignore")
                || n.eq_ignore_ascii_case(".git")
                || n.eq_ignore_ascii_case("exclude")
                    && path.parent().is_some_and(|p| p.ends_with("info"))
        })
    }

    /// Use the same invalidation policy for Explorer operations even when
    /// the OS cannot establish a recursive watch.
    pub fn structural(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut changes = Self::None;
        for path in paths {
            if Self::changes_rules(&path) {
                return Self::Full;
            }
            changes.add_path(path);
            if matches!(changes, Self::Full) {
                break;
            }
        }
        changes
    }

    fn add_path(&mut self, path: PathBuf) {
        if matches!(self, Self::Full) {
            return;
        }
        if !matches!(self, Self::Paths(_)) {
            *self = Self::Paths(BTreeSet::new());
        }
        if let Self::Paths(paths) = self {
            // A directory event already covers every child, e.g. a copy
            // of a whole folder. Avoid queueing thousands of its files.
            if path.ancestors().any(|p| paths.contains(p)) {
                return;
            }
            paths.insert(path);
            if paths.len() > MAX_CHANGED_PATHS {
                // A build often writes hundreds of siblings inside one
                // ignored output folder. Reconcile those directories together.
                let parents: BTreeSet<_> = paths.iter().filter_map(|p| p.parent()).collect();
                if parents.len() > MAX_CHANGED_PATHS
                    || parents.iter().any(|p| p.as_os_str().is_empty())
                    || paths.iter().any(|p| p.parent().is_none())
                {
                    *self = Self::Full;
                } else {
                    *paths = parents.into_iter().map(Path::to_owned).collect();
                }
            }
        }
    }

    pub fn merge(&mut self, next: Self) {
        match next {
            Self::Full => *self = Self::Full,
            Self::Paths(paths) => {
                for path in paths {
                    self.add_path(path);
                }
            }
            Self::Contents if matches!(self, Self::None) => *self = Self::Contents,
            _ => {}
        }
    }

    fn record(&mut self, result: notify::Result<notify::Event>) {
        use notify::event::ModifyKind;
        if matches!(self, Self::Full) {
            return;
        }
        let Ok(event) = result else {
            *self = Self::Full;
            return;
        };
        if event.need_rescan() {
            *self = Self::Full;
            return;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if event.paths.is_empty() || matches!(event.kind, EventKind::Any | EventKind::Other) {
            *self = Self::Full;
            return;
        }
        for path in event.paths {
            // A rule can affect arbitrary descendants. Also handle git's
            // repository-local exclude file and nested repository boundaries.
            if Self::changes_rules(&path) {
                *self = Self::Full;
                return;
            }
            match event.kind {
                // ReadDirectoryChangesW reports FILE_ACTION_MODIFIED as Any.
                // New/deleted paths and both ends of renames have distinct events.
                EventKind::Modify(ModifyKind::Data(_)) => self.merge(Self::Contents),
                #[cfg(windows)]
                EventKind::Modify(ModifyKind::Any) => self.merge(Self::Contents),
                _ => self.add_path(path),
            }
        }
    }
}

/// The callback never performs I/O, walks a directory or waits for a scan.
pub struct RescanWatcher {
    _watcher: RecommendedWatcher,
    pending: Arc<Mutex<WorkspaceChanges>>,
}

impl RescanWatcher {
    pub fn watch(root: &Path) -> notify::Result<Self> {
        let pending = Arc::new(Mutex::new(WorkspaceChanges::None));
        let signal = pending.clone();
        let mut watcher = notify::recommended_watcher(move |result| {
            signal
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .record(result);
        })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: watcher,
            pending,
        })
    }

    pub fn take_changes(&self) -> WorkspaceChanges {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|err| err.into_inner()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsChange {
    pub paths: Vec<PathBuf>,
    pub kind: String,
}

pub struct WorkspaceWatcher {
    _watcher: RecommendedWatcher,
    receiver: Receiver<FsChange>,
}

impl std::fmt::Debug for WorkspaceWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceWatcher").finish_non_exhaustive()
    }
}

impl WorkspaceWatcher {
    pub fn watch(root: impl AsRef<Path>) -> notify::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result {
                    let Some(kind) = rescan_worthy_kind(&event.kind) else {
                        return;
                    };
                    let _ = sender.send(FsChange {
                        paths: event.paths,
                        kind: kind.to_owned(),
                    });
                }
            })?;
        watcher.watch(root.as_ref(), RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: watcher,
            receiver,
        })
    }

    pub fn try_changes(&self) -> Vec<FsChange> {
        self.receiver.try_iter().collect()
    }
}

/// Labels for event kinds that should trigger an explorer rebuild.
///
/// Pure [`EventKind::Access`] is ignored — access storms on large trees (e.g. home
/// directories) otherwise keep the UI stuck on indexing.
pub fn rescan_worthy_kind(kind: &EventKind) -> Option<&'static str> {
    match kind {
        EventKind::Create(_) => Some("create"),
        EventKind::Modify(_) => Some("modify"),
        EventKind::Remove(_) => Some("remove"),
        EventKind::Any => Some("any"),
        EventKind::Other => Some("other"),
        EventKind::Access(_) => None,
    }
}

/// Outcome of a debounced watch tick for explorer rebuilds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebouncedRescanAction {
    /// Debounce window has not elapsed.
    Wait,
    /// A scan is already running — queue at most one follow-up.
    QueuePending,
    /// Schedule a rebuild now.
    ScheduleNow,
}

/// Decide how to act when the watch poller wakes.
pub fn debounced_rescan_action(
    deadline_reached: bool,
    scan_in_progress: bool,
) -> DebouncedRescanAction {
    if !deadline_reached {
        return DebouncedRescanAction::Wait;
    }
    if scan_in_progress {
        DebouncedRescanAction::QueuePending
    } else {
        DebouncedRescanAction::ScheduleNow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};

    fn event(kind: EventKind, path: &str) -> notify::Result<notify::Event> {
        Ok(notify::Event::new(kind).add_path(path.into()))
    }

    #[test]
    fn change_storm_coalesces_and_rearms() {
        let mut pending = WorkspaceChanges::None;
        for _ in 0..100_000 {
            pending.record(event(
                EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)),
                "a.rs",
            ));
        }
        assert_eq!(pending, WorkspaceChanges::Contents);
        pending.record(event(EventKind::Create(CreateKind::File), "b"));
        pending.record(event(EventKind::Remove(RemoveKind::File), "b"));
        pending.merge(WorkspaceChanges::Contents);
        assert_eq!(
            std::mem::take(&mut pending),
            WorkspaceChanges::Paths(BTreeSet::from(["b".into()]))
        );
        pending.record(event(EventKind::Access(AccessKind::Read), "x"));
        assert_eq!(pending, WorkspaceChanges::None);
        for i in 0..=MAX_CHANGED_PATHS {
            pending.add_path(i.to_string().into());
        }
        assert_eq!(pending, WorkspaceChanges::Full);
    }

    #[test]
    fn sibling_storm_collapses_to_subdirectory_but_rules_still_win() {
        let mut pending = WorkspaceChanges::structural(
            (0..4096).map(|i| PathBuf::from("target").join(i.to_string())),
        );
        assert_eq!(
            pending,
            WorkspaceChanges::Paths(BTreeSet::from(["target".into()]))
        );
        pending.merge(WorkspaceChanges::structural(["target/.ignore".into()]));
        assert_eq!(pending, WorkspaceChanges::Full);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires live Windows file notifications"]
    fn native_write_and_rename_update_the_existing_index() {
        use std::io::Write;
        use std::time::{Duration, Instant};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old = root.join("one.txt");
        let new = root.join("two.txt");
        std::fs::write(&old, b"first").unwrap();
        let index = crate::FileIndex::build(root, false).unwrap();
        let watch = RescanWatcher::watch(root).unwrap();
        let wait = |ready: &dyn Fn(&WorkspaceChanges) -> bool| {
            let start = Instant::now();
            let mut all = WorkspaceChanges::None;
            loop {
                std::thread::sleep(Duration::from_millis(10));
                all.merge(watch.take_changes());
                if ready(&all) {
                    return all;
                }
                assert!(start.elapsed() < Duration::from_secs(3), "received {all:?}");
            }
        };
        std::fs::OpenOptions::new()
            .append(true)
            .open(&old)
            .unwrap()
            .write_all(b"second")
            .unwrap();
        let write = wait(&|e| *e != WorkspaceChanges::None);
        assert_eq!(write, WorkspaceChanges::Contents);
        assert!(index.updated(write).unwrap().is_none());
        std::fs::rename(&old, &new).unwrap();
        let rename = wait(
            &|e| matches!(e, WorkspaceChanges::Paths(p) if p.contains(&old) && p.contains(&new)),
        );
        let next = index.updated(rename).unwrap().unwrap();
        assert_eq!(
            next.entries(),
            crate::FileIndex::build(root, false).unwrap().entries()
        );
    }

    #[test]
    fn rules_lost_events_and_errors_require_full_reconciliation() {
        use notify::event::{DataChange, Flag};
        let modify = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        for result in [
            event(modify, "src/.gitignore"),
            event(modify, ".git/info/exclude"),
            event(modify, ".ignore"),
            Ok(notify::Event::new(modify)
                .add_path("a".into())
                .set_flag(Flag::Rescan)),
            Err(notify::Error::generic("overflow")),
        ] {
            let mut changes = WorkspaceChanges::Contents;
            changes.record(result);
            assert_eq!(changes, WorkspaceChanges::Full);
        }
    }

    #[test]
    fn access_events_are_not_rescan_worthy() {
        assert_eq!(
            rescan_worthy_kind(&EventKind::Access(AccessKind::Any)),
            None
        );
        assert_eq!(
            rescan_worthy_kind(&EventKind::Access(AccessKind::Read)),
            None
        );
    }

    #[test]
    fn create_modify_remove_are_rescan_worthy() {
        assert_eq!(
            rescan_worthy_kind(&EventKind::Create(CreateKind::Any)),
            Some("create")
        );
        assert_eq!(
            rescan_worthy_kind(&EventKind::Modify(ModifyKind::Any)),
            Some("modify")
        );
        assert_eq!(
            rescan_worthy_kind(&EventKind::Remove(RemoveKind::Any)),
            Some("remove")
        );
        assert_eq!(rescan_worthy_kind(&EventKind::Any), Some("any"));
    }

    #[test]
    fn debounced_rescan_queues_while_busy() {
        assert_eq!(
            debounced_rescan_action(false, false),
            DebouncedRescanAction::Wait
        );
        assert_eq!(
            debounced_rescan_action(true, true),
            DebouncedRescanAction::QueuePending
        );
        assert_eq!(
            debounced_rescan_action(true, false),
            DebouncedRescanAction::ScheduleNow
        );
    }
}
