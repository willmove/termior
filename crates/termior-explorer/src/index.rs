use crate::WorkspaceChanges;
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use termior_explorer_core::fuzzy::{fuzzy_match_limit, FuzzyHit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Folder,
    Rust,
    JavaScript,
    TypeScript,
    Python,
    Go,
    Java,
    Html,
    Css,
    Json,
    Markdown,
    Image,
    Config,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub relative: String,
    pub depth: usize,
    pub is_dir: bool,
    pub icon: IconKind,
}

/// Why a walk entry was skipped. Values are user-facing labels, not raw OS text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    PermissionDenied,
    NotFound,
    Loop,
    Unreadable,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PermissionDenied => "Permission denied",
            Self::NotFound => "Not found",
            Self::Loop => "Symbolic link loop",
            Self::Unreadable => "Unable to read",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Path relative to the workspace root when possible; otherwise absolute.
    pub path: PathBuf,
    pub reason: SkipReason,
}

impl SkippedEntry {
    /// Platform-native separators for UI (no mixed `/` and `\`).
    pub fn display_path(&self) -> String {
        platform_path(&self.path)
    }
}

#[derive(Debug, Clone)]
pub struct FileIndex {
    root: PathBuf,
    show_dotfiles: bool,
    entries: Vec<FileEntry>,
    skipped: Vec<SkippedEntry>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("workspace root is not a directory: {0}")]
    NotDirectory(PathBuf),
}

/// Walk depth that yields only the workspace root's direct children.
///
/// Matches `ignore::WalkBuilder::max_depth(Some(1))`: depth 0 is the root itself
/// (skipped), depth 1 is immediate children.
pub const SHALLOW_MAX_DEPTH: usize = 1;

#[derive(Default)]
struct ChangeScope {
    changed: HashSet<PathBuf>,
    ancestors: HashSet<PathBuf>,
}

impl ChangeScope {
    fn covers(&self, path: &Path) -> bool {
        path.ancestors().any(|p| self.changed.contains(p))
    }
}

impl FileIndex {
    /// Full recursive index (respects gitignore / ignore files).
    pub fn build(root: impl AsRef<Path>, show_dotfiles: bool) -> Result<Self, IndexError> {
        Self::build_with_max_depth(root, show_dotfiles, None)
    }

    /// Index only direct children of `root` for a fast first paint.
    ///
    /// A subsequent [`Self::build`] / [`Self::refresh`] can replace this atomically
    /// with a deep index for the same root.
    pub fn build_shallow(root: impl AsRef<Path>, show_dotfiles: bool) -> Result<Self, IndexError> {
        Self::build_with_max_depth(root, show_dotfiles, Some(SHALLOW_MAX_DEPTH))
    }

    fn build_with_max_depth(
        root: impl AsRef<Path>,
        show_dotfiles: bool,
        max_depth: Option<usize>,
    ) -> Result<Self, IndexError> {
        let root = root.as_ref();
        if !root.is_dir() {
            return Err(IndexError::NotDirectory(root.to_path_buf()));
        }
        let mut index = Self {
            root: root.to_path_buf(),
            show_dotfiles,
            entries: Vec::new(),
            skipped: Vec::new(),
        };
        index.refresh_with_max_depth(max_depth)?;
        Ok(index)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    pub fn skipped(&self) -> &[SkippedEntry] {
        &self.skipped
    }

    pub fn set_show_dotfiles(&mut self, show: bool) -> Result<(), IndexError> {
        self.show_dotfiles = show;
        self.refresh()
    }

    pub fn refresh(&mut self) -> Result<(), IndexError> {
        self.refresh_with_max_depth(None)
    }

    /// Replace entries with a shallow (direct-children) listing of the same root.
    pub fn refresh_shallow(&mut self) -> Result<(), IndexError> {
        self.refresh_with_max_depth(Some(SHALLOW_MAX_DEPTH))
    }

    fn refresh_with_max_depth(&mut self, max_depth: Option<usize>) -> Result<(), IndexError> {
        self.walk(max_depth, None)
    }

    /// Return a replacement only if the directory structure changed. Run on
    /// a worker with a shared immutable index. Keep the walk rooted at the
    /// original workspace so inherited ignore rules and symlink boundaries
    /// are identical to a full refresh.
    pub fn updated(&self, changes: WorkspaceChanges) -> Result<Option<Self>, IndexError> {
        let rebuild = || Self::build(&self.root, self.show_dotfiles).map(Some);
        let paths = match changes {
            WorkspaceChanges::None | WorkspaceChanges::Contents => return Ok(None),
            WorkspaceChanges::Full => return rebuild(),
            WorkspaceChanges::Paths(paths) => paths,
        };
        if !self.skipped.is_empty() {
            return rebuild();
        }
        let mut scope = ChangeScope::default();
        let mut removed = Vec::new();
        let mut removed_directories = HashSet::new();
        for path in paths {
            let Ok(relative) = path.strip_prefix(&self.root) else {
                return rebuild();
            };
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return rebuild();
            }
            if let Some(i) = self.locate(&path) {
                removed.push(i);
                if self.entries[i].is_dir {
                    removed_directories.insert(path.clone());
                }
            }
            scope.ancestors.extend(
                path.ancestors()
                    .skip(1)
                    .take_while(|p| *p != self.root)
                    .map(Path::to_owned),
            );
            scope.changed.insert(path);
        }
        if scope.changed.is_empty() {
            return Ok(None);
        }
        let scope = Arc::new(scope);
        let mut patch = Self {
            root: self.root.clone(),
            show_dotfiles: self.show_dotfiles,
            entries: Vec::new(),
            skipped: Vec::new(),
        };
        patch.walk(None, Some(scope.clone()))?;
        // A new ancestor without its own event, a permission error, or a
        // missing parent requires reconciliation outside the named paths.
        let mut parents: HashSet<_> = scope
            .ancestors
            .iter()
            .filter(|p| !scope.covers(p) && self.locate(p).is_some())
            .collect();
        let mut inconsistent = false;
        patch.entries.retain(|entry| {
            if scope.covers(&entry.path) {
                return true;
            }
            inconsistent |= !entry.is_dir || !parents.remove(&entry.path);
            false
        });
        if !patch.skipped.is_empty() || inconsistent || !parents.is_empty() {
            return rebuild();
        }
        if !removed_directories.is_empty() {
            removed.extend(self.entries.iter().enumerate().filter_map(|(i, entry)| {
                entry
                    .path
                    .ancestors()
                    .skip(1)
                    .any(|p| removed_directories.contains(p))
                    .then_some(i)
            }));
        }
        removed.sort_unstable();
        removed.dedup();
        // Atomic saves often remove and recreate the exact same file.
        if removed
            .iter()
            .map(|&i| &self.entries[i])
            .eq(patch.entries.iter())
        {
            return Ok(None);
        }

        // The old slice and patch are already sorted. Copy retained runs
        // once, avoiding a new lowercase key and a re-sort for every file.
        let mut entries =
            Vec::with_capacity(self.entries.len() - removed.len() + patch.entries.len());
        let mut first = 0;
        let mut removed = removed.into_iter().peekable();
        let mut retain_until = |end: usize, entries: &mut Vec<FileEntry>| {
            while let Some(&i) = removed.peek().filter(|&&i| i < end) {
                entries.extend_from_slice(&self.entries[first..i]);
                first = i + 1;
                removed.next();
            }
            entries.extend_from_slice(&self.entries[first..end]);
            first = end;
        };
        let mut offset = 0;
        for entry in patch.entries.drain(..) {
            let key = entry.relative.to_lowercase();
            offset += self.entries[offset..].partition_point(|old| {
                (old.is_dir && !entry.is_dir)
                    || (old.is_dir == entry.is_dir && old.relative.to_lowercase() <= key)
            });
            retain_until(offset, &mut entries);
            entries.push(entry);
        }
        retain_until(self.entries.len(), &mut entries);
        patch.entries = entries;
        Ok(Some(patch))
    }

    fn locate(&self, path: &Path) -> Option<usize> {
        let key = normalize_path(path.strip_prefix(&self.root).ok()?).to_lowercase();
        let split = self.entries.partition_point(|e| e.is_dir);
        for (start, part) in [(0, &self.entries[..split]), (split, &self.entries[split..])] {
            let at = part.partition_point(|e| e.relative.to_lowercase() < key);
            if let Some(n) = part[at..]
                .iter()
                .take_while(|e| e.relative.to_lowercase() == key)
                .position(|entry| entry.path == path)
            {
                return Some(start + at + n);
            }
        }
        None
    }

    fn walk(
        &mut self,
        max_depth: Option<usize>,
        scope: Option<Arc<ChangeScope>>,
    ) -> Result<(), IndexError> {
        if !self.root.is_dir() {
            return Err(IndexError::NotDirectory(self.root.clone()));
        }
        let mut builder = WalkBuilder::new(&self.root);
        builder
            .hidden(!self.show_dotfiles)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .require_git(false)
            .ignore(true)
            .parents(true)
            .max_depth(max_depth);
        if let Some(scope) = scope {
            builder.filter_entry(move |entry| {
                scope.ancestors.contains(entry.path()) || scope.covers(entry.path())
            });
        }
        let mut entries = Vec::new();
        let mut skipped = Vec::new();
        for result in builder.build() {
            let dent = match result {
                Ok(dent) => dent,
                Err(error) => {
                    // Soft ignore-file / glob issues must not abort or clutter the UI.
                    if is_soft_walk_error(&error) {
                        continue;
                    }
                    let path = walk_error_path(&error).unwrap_or_else(|| self.root.clone());
                    if path == self.root {
                        return Err(IndexError::NotDirectory(self.root.clone()));
                    }
                    let relative = path
                        .strip_prefix(&self.root)
                        .unwrap_or(path.as_path())
                        .to_path_buf();
                    skipped.push(SkippedEntry {
                        path: relative,
                        reason: classify_walk_error(&error),
                    });
                    continue;
                }
            };
            if dent.path() == self.root {
                continue;
            }
            let relative_path = dent.path().strip_prefix(&self.root).unwrap_or(dent.path());
            let relative = normalize_path(relative_path);
            let is_dir = dent.file_type().is_some_and(|kind| kind.is_dir());
            entries.push(FileEntry {
                path: dent.path().to_path_buf(),
                depth: relative_path.components().count().saturating_sub(1),
                icon: icon_for(relative_path, is_dir),
                relative,
                is_dir,
            });
        }
        // Compute Unicode case folding once per path, not on both sides
        // of every sort comparison. Directories are always a contiguous prefix.
        entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.relative.to_lowercase()));
        skipped.sort_by_cached_key(|entry| platform_path(&entry.path).to_lowercase());
        self.entries = entries;
        self.skipped = skipped;
        Ok(())
    }

    pub fn files(&self) -> &[FileEntry] {
        &self.entries[self.entries.partition_point(|entry| entry.is_dir)..]
    }

    pub fn fuzzy(&self, query: &str, limit: usize) -> Vec<FuzzyHit> {
        fuzzy_match_limit(
            query,
            self.files().iter().map(|entry| entry.relative.as_str()),
            limit,
        )
    }
}

fn is_soft_walk_error(error: &ignore::Error) -> bool {
    if error.is_partial() {
        return true;
    }
    matches!(
        error,
        ignore::Error::Glob { .. }
            | ignore::Error::UnrecognizedFileType(_)
            | ignore::Error::InvalidDefinition
    )
}

fn walk_error_path(error: &ignore::Error) -> Option<PathBuf> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path.clone()),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            walk_error_path(err)
        }
        ignore::Error::Partial(errors) => errors.iter().find_map(walk_error_path),
        ignore::Error::Loop { child, .. } => Some(child.clone()),
        _ => None,
    }
}

fn classify_walk_error(error: &ignore::Error) -> SkipReason {
    if walk_error_is_loop(error) {
        return SkipReason::Loop;
    }
    match error.io_error().map(|io| io.kind()) {
        Some(std::io::ErrorKind::PermissionDenied) => SkipReason::PermissionDenied,
        Some(std::io::ErrorKind::NotFound) => SkipReason::NotFound,
        _ => SkipReason::Unreadable,
    }
}

fn walk_error_is_loop(error: &ignore::Error) -> bool {
    match error {
        ignore::Error::Loop { .. } => true,
        ignore::Error::WithPath { err, .. }
        | ignore::Error::WithDepth { err, .. }
        | ignore::Error::WithLineNumber { err, .. } => walk_error_is_loop(err),
        ignore::Error::Partial(errors) => errors.iter().any(walk_error_is_loop),
        _ => false,
    }
}

/// Internal index paths stay `/`-normalized for fuzzy matching.
fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// UI / skipped-entry paths use the platform separator consistently.
fn platform_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join(std::path::MAIN_SEPARATOR_STR)
}

fn icon_for(path: &Path, is_dir: bool) -> IconKind {
    if is_dir {
        return IconKind::Folder;
    }
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(name, "Cargo.toml" | "package.json" | "pyproject.toml") {
        return IconKind::Config;
    }
    match ext.as_str() {
        "rs" => IconKind::Rust,
        "js" | "jsx" | "mjs" | "cjs" => IconKind::JavaScript,
        "ts" | "tsx" | "mts" | "cts" => IconKind::TypeScript,
        "py" | "pyi" => IconKind::Python,
        "go" => IconKind::Go,
        "java" => IconKind::Java,
        "html" | "htm" => IconKind::Html,
        "css" | "scss" | "sass" | "less" => IconKind::Css,
        "json" | "jsonc" => IconKind::Json,
        "md" | "markdown" => IconKind::Markdown,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => IconKind::Image,
        "toml" | "yaml" | "yml" | "ini" => IconKind::Config,
        _ => IconKind::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(windows)]
    use std::process::Command;

    #[test]
    fn index_respects_gitignore_and_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main(){}").unwrap();
        fs::write(dir.path().join("ignored.log"), "x").unwrap();
        fs::write(dir.path().join(".hidden"), "x").unwrap();
        fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        let index = FileIndex::build(dir.path(), false).unwrap();
        let paths: Vec<&str> = index
            .entries()
            .iter()
            .map(|e| e.relative.as_str())
            .collect();
        assert!(paths.contains(&"src/main.rs"));
        assert!(!paths.contains(&"ignored.log"));
        assert!(!paths.contains(&".hidden"));
        assert!(index.skipped().is_empty());
    }

    fn changed(root: &Path, paths: &[&str]) -> WorkspaceChanges {
        WorkspaceChanges::Paths(paths.iter().map(|p| root.join(p)).collect())
    }

    #[test]
    fn scoped_index_matches_fresh_walk_for_create_rename_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for sub in [
            "src/nested",
            "src/neighbour",
            "unrelated/some/path",
            "ignored",
        ] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        fs::write(root.join(".gitignore"), "ignored/\n*.log\n").unwrap();
        fs::write(root.join("src/.ignore"), "*.bak\n").unwrap();
        for file in [
            "src/nested/中文.rs",
            "src/neighbour/a.rs",
            "unrelated/some/path/test",
            "z",
        ] {
            fs::write(root.join(file), "x").unwrap();
        }
        let mut index = FileIndex::build(root, false).unwrap();
        fs::write(root.join("src/neighbour/a.rs"), "contents").unwrap();
        assert!(index.updated(WorkspaceChanges::Contents).unwrap().is_none());
        assert!(index
            .updated(changed(root, &["src/neighbour/a.rs"]))
            .unwrap()
            .is_none());
        for file in [
            "ignored/a.rs",
            "src/nested/ignore.log",
            "src/nested/ignore.bak",
        ] {
            fs::write(root.join(file), "x").unwrap();
            assert!(index.updated(changed(root, &[file])).unwrap().is_none());
        }
        fs::write(root.join("src/nested/b.rs"), "new").unwrap();
        fs::write(root.join("A.md"), "x").unwrap();
        index = index
            .updated(changed(root, &["src/nested/b.rs", "A.md"]))
            .unwrap()
            .unwrap();
        assert_eq!(
            index.entries(),
            FileIndex::build(root, false).unwrap().entries()
        );
        fs::rename(root.join("src/nested"), root.join("src/moved")).unwrap();
        index = index
            .updated(changed(
                root,
                &["src/nested", "src/moved", "src/moved/b.rs"],
            ))
            .unwrap()
            .unwrap();
        assert_eq!(
            index.entries(),
            FileIndex::build(root, false).unwrap().entries()
        );
        fs::remove_file(root.join("src/neighbour/a.rs")).unwrap();
        fs::remove_file(root.join("z")).unwrap();
        index = index
            .updated(changed(root, &["src/neighbour/a.rs", "z"]))
            .unwrap()
            .unwrap();
        assert_eq!(
            index.entries(),
            FileIndex::build(root, false).unwrap().entries()
        );
        fs::write(root.join(".gitignore"), "").unwrap();
        index = index.updated(WorkspaceChanges::Full).unwrap().unwrap();
        assert_eq!(
            index.entries(),
            FileIndex::build(root, false).unwrap().entries()
        );
    }

    #[test]
    #[ignore = "local filesystem benchmark"]
    fn benchmark_workspace_changes() {
        let directories: usize = std::env::var("TERMIOR_INDEX_BENCH_DIRS")
            .map_or(100, |n| n.parse().expect("integer directory count"));
        assert!((7..=1_000).contains(&directories));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for i in 0..directories {
            let path = root.join(format!("src-{i}"));
            fs::create_dir(&path).unwrap();
            for f in 0..100 {
                fs::write(path.join(format!("file-{f}.rs")), "text").unwrap();
            }
        }
        let index = FileIndex::build(root, false).unwrap();
        assert_eq!(index.files().len(), directories * 100);
        eprintln!("directories={directories} files={}", index.files().len());
        for i in 0..7 {
            let file = format!("src-{i}/new.rs");
            fs::write(root.join(&file), "new").unwrap();
            let mut base = None;
            let mut current = None;
            for full in [i % 2 == 0, i % 2 != 0] {
                let t = std::time::Instant::now();
                let result = index
                    .updated(if full {
                        WorkspaceChanges::Full
                    } else {
                        changed(root, &[&file])
                    })
                    .unwrap()
                    .unwrap();
                eprintln!(
                    "round={i} full={full} ms={:.3}",
                    t.elapsed().as_secs_f64() * 1e3
                );
                if full {
                    base = Some(result)
                } else {
                    current = Some(result)
                }
            }
            assert_eq!(base.unwrap().entries(), current.unwrap().entries());
            fs::remove_file(root.join(file)).unwrap();
        }
    }

    #[test]
    fn fuzzy_returns_files_not_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "x").unwrap();
        let index = FileIndex::build(dir.path(), true).unwrap();
        let hits = index.fuzzy("main", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "src/main.rs");
    }

    #[test]
    fn missing_root_is_the_only_hard_failure() {
        let missing = tempfile::tempdir().unwrap().path().join("does-not-exist");
        let error = FileIndex::build(&missing, false).unwrap_err();
        assert!(matches!(error, IndexError::NotDirectory(_)));
    }

    #[test]
    fn shallow_index_lists_only_direct_children() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/nested")).unwrap();
        fs::write(dir.path().join("readme.md"), "hi").unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main(){}").unwrap();
        fs::write(dir.path().join("src/nested/deep.rs"), "x").unwrap();

        let shallow = FileIndex::build_shallow(dir.path(), true).unwrap();
        let paths: Vec<&str> = shallow
            .entries()
            .iter()
            .map(|e| e.relative.as_str())
            .collect();
        assert!(paths.contains(&"readme.md"), "{paths:?}");
        assert!(paths.contains(&"src"), "{paths:?}");
        assert!(
            !paths.iter().any(|p| p.contains('/')),
            "shallow must not include nested paths: {paths:?}"
        );

        let deep = FileIndex::build(dir.path(), true).unwrap();
        let deep_paths: Vec<&str> = deep.entries().iter().map(|e| e.relative.as_str()).collect();
        assert!(deep_paths.contains(&"src/main.rs"), "{deep_paths:?}");
        assert!(deep_paths.contains(&"src/nested/deep.rs"), "{deep_paths:?}");
    }

    #[test]
    fn shallow_then_deep_can_atomically_replace() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "x").unwrap();

        let mut index = FileIndex::build_shallow(dir.path(), true).unwrap();
        assert_eq!(index.root(), dir.path());
        assert!(index.entries().iter().all(|e| !e.relative.contains('/')));

        index.refresh().unwrap();
        assert_eq!(index.root(), dir.path());
        assert!(
            index.entries().iter().any(|e| e.relative == "src/main.rs"),
            "deep refresh must replace shallow entries"
        );
    }

    #[test]
    fn shallow_stays_fast_on_wide_nested_tree() {
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        for i in 0..150 {
            let nested = dir.path().join(format!("bucket{i}/nested/deep"));
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("file.txt"), "x").unwrap();
        }
        let start = Instant::now();
        let shallow = FileIndex::build_shallow(dir.path(), true).unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "shallow listing should stay interactive, took {elapsed:?}"
        );
        assert_eq!(shallow.entries().len(), 150);
        assert!(shallow.entries().iter().all(|e| !e.relative.contains('/')));
    }

    #[test]
    fn shallow_build_survives_unreadable_child() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("ok.txt"), "x").unwrap();
        let secret = dir.path().join("secret");
        fs::create_dir_all(&secret).unwrap();
        let _guard = deny_read(&secret);

        let index = FileIndex::build_shallow(dir.path(), true).unwrap();
        let paths: Vec<&str> = index
            .entries()
            .iter()
            .map(|e| e.relative.as_str())
            .collect();
        assert!(paths.contains(&"ok.txt"), "{paths:?}");
        assert!(paths.contains(&"src"), "{paths:?}");
    }

    #[test]
    fn unreadable_subdirectory_is_skipped_and_rest_indexed() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main(){}").unwrap();
        fs::write(dir.path().join("readme.md"), "hi").unwrap();
        let secret = dir.path().join("secret");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("hidden.txt"), "nope").unwrap();

        let _guard = deny_read(&secret);

        let index = FileIndex::build(dir.path(), true).unwrap();
        let paths: Vec<&str> = index
            .entries()
            .iter()
            .map(|e| e.relative.as_str())
            .collect();
        assert!(
            paths.contains(&"src/main.rs"),
            "readable files must still be indexed: {paths:?}"
        );
        assert!(paths.contains(&"readme.md"), "{paths:?}");
        assert!(
            !paths.iter().any(|p| p.contains("hidden")),
            "contents of unreadable dir must not appear: {paths:?}"
        );
        assert!(
            !index.skipped().is_empty(),
            "expected at least one skipped entry"
        );
        for skipped in index.skipped() {
            let shown = skipped.display_path();
            #[cfg(windows)]
            assert!(!shown.contains('/'), "windows path must use \\: {shown}");
            #[cfg(unix)]
            assert!(!shown.contains('\\'), "unix path must use /: {shown}");
            assert!(!skipped.reason.as_str().is_empty());
            // Must not surface raw OS / HRESULT text.
            assert!(!skipped.reason.as_str().contains("os error"));
            assert!(!skipped.reason.as_str().contains("0x"));
        }
    }

    struct DenyReadGuard(PathBuf);

    impl Drop for DenyReadGuard {
        fn drop(&mut self) {
            restore_read(&self.0);
        }
    }

    fn deny_read(path: &Path) -> DenyReadGuard {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o000);
            fs::set_permissions(path, perms).unwrap();
        }
        #[cfg(windows)]
        {
            // Deny Everyone (S-1-1-0) read on the directory so WalkBuilder cannot list it.
            let status = Command::new("icacls")
                .arg(path)
                .args(["/deny", "*S-1-1-0:(OI)(CI)R"])
                .status()
                .expect("icacls deny");
            assert!(status.success(), "icacls deny failed");
        }
        DenyReadGuard(path.to_path_buf())
    }

    fn restore_read(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(path) {
                let mut perms = meta.permissions();
                perms.set_mode(0o755);
                let _ = fs::set_permissions(path, perms);
            }
        }
        #[cfg(windows)]
        {
            let _ = Command::new("icacls")
                .arg(path)
                .args(["/remove:d", "*S-1-1-0"])
                .status();
        }
    }
}
