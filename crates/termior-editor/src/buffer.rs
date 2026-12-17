//! Rope-backed buffer, selection, search and undo history (FR-EDIT-01/03).

use ropey::Rope;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    /// Character offset, never a byte offset.
    pub char_index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub char_range: Range<usize>,
    pub line: usize,
}

/// A byte-based point used to keep tree-sitter's existing syntax tree in sync with rope edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPoint {
    pub row: usize,
    pub column: usize,
}

/// The coordinates of one mutation before and after it is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_position: TextPoint,
    pub old_end_position: TextPoint,
    pub new_end_position: TextPoint,
}

/// A small, owned slice of the rope suitable for rendering a virtualized viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportText {
    pub start_line: usize,
    pub start_char: usize,
    pub start_byte: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
struct EditRecord {
    before_id: u64,
    after_id: u64,
    range_before: Range<usize>,
    removed: String,
    inserted: String,
    cursor_before: Cursor,
    cursor_after: Cursor,
    selection_before: Option<Selection>,
    selection_after: Option<Selection>,
}

#[derive(Debug)]
pub struct EditorBuffer {
    path: Option<PathBuf>,
    rope: Rope,
    cursor: Cursor,
    selection: Option<Selection>,
    undo: Vec<EditRecord>,
    redo: Vec<EditRecord>,
    pending_edits: Vec<BufferEdit>,
    revision: u64,
    // Revisions increase even on undo. State IDs can return to a save point.
    state_id: u64,
    saved_id: u64,
    baseline: Option<Rope>,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("character range {start}..{end} is outside buffer length {len}")]
    OutOfBounds {
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("Expected a UTF-8 text file up to 50 MiB")]
    Unsupported,
    #[error("buffer has no file path")]
    NoPath,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub const MAX_OPEN_BYTES: u64 = 50 * 1024 * 1024;
pub const READ_ONLY_BYTES: usize = 10 * 1024 * 1024;

/// Immutable copy-on-write snapshot. The editor can keep accepting input
/// while the worker materializes the text, flushes and publishes the file.
pub struct DocumentSave {
    path: PathBuf,
    text: Rope,
    state_id: u64,
    baseline: Option<Rope>,
}

impl DocumentSave {
    pub fn write(&self) -> Result<(), EditError> {
        termior_store::atomic::write_document(
            &self.path,
            self.baseline
                .as_ref()
                .map(ToString::to_string)
                .as_deref()
                .map(str::as_bytes),
            self.text.to_string().as_bytes(),
        )?;
        Ok(())
    }
}

impl EditorBuffer {
    pub fn new(text: &str) -> Self {
        Self {
            path: None,
            rope: Rope::from_str(text),
            cursor: Cursor::default(),
            selection: None,
            undo: Vec::new(),
            redo: Vec::new(),
            pending_edits: Vec::new(),
            revision: 0,
            state_id: 0,
            saved_id: 0,
            baseline: None,
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, EditError> {
        let path = path.as_ref();
        use std::io::Read;
        let file = std::fs::File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > MAX_OPEN_BYTES {
            return Err(EditError::Unsupported);
        }
        let mut text = String::new();
        file.take(MAX_OPEN_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_OPEN_BYTES || text.contains('\0') {
            return Err(EditError::Unsupported);
        }
        let mut buffer = Self::new(&text);
        buffer.path = Some(path.to_path_buf());
        buffer.baseline = Some(buffer.rope.clone());
        Ok(buffer)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: impl Into<PathBuf>) {
        self.path = Some(path.into());
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Copy only the requested line window instead of materializing the complete document.
    pub fn text_for_lines(&self, range: Range<usize>) -> ViewportText {
        let line_count = self.len_lines();
        let start_line = range.start.min(line_count.saturating_sub(1));
        let end_line = range.end.max(start_line).min(line_count);
        let start_char = self.rope.line_to_char(start_line);
        let end_char = if end_line < line_count {
            self.rope.line_to_char(end_line)
        } else {
            self.len_chars()
        };
        ViewportText {
            start_line,
            start_char,
            start_byte: self.rope.char_to_byte(start_char),
            text: self.rope.slice(start_char..end_char).to_string(),
        }
    }

    pub fn byte_for_char(&self, char_index: usize) -> Result<usize, EditError> {
        self.check_range(char_index..char_index)?;
        Ok(self.rope.char_to_byte(char_index))
    }

    /// Drain the ordered edits that have not yet been applied to the syntax tree.
    pub fn take_pending_edits(&mut self) -> Vec<BufferEdit> {
        std::mem::take(&mut self.pending_edits)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.state_id != self.saved_id
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn set_cursor(&mut self, char_index: usize) -> Result<(), EditError> {
        self.check_range(char_index..char_index)?;
        self.cursor.char_index = char_index;
        self.selection = None;
        Ok(())
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub fn set_selection(&mut self, anchor: usize, head: usize) -> Result<(), EditError> {
        self.check_range(anchor..head)?;
        self.selection = Some(Selection { anchor, head });
        self.cursor.char_index = head;
        Ok(())
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        let range = self.selection?.range();
        Some(self.rope.slice(range).to_string())
    }

    pub fn insert(&mut self, text: &str) -> Result<(), EditError> {
        let range = self
            .selection
            .map(Selection::range)
            .unwrap_or(self.cursor.char_index..self.cursor.char_index);
        self.replace(range, text)
    }

    pub fn delete(&mut self, range: Range<usize>) -> Result<(), EditError> {
        self.replace(range, "")
    }

    pub fn replace(&mut self, range: Range<usize>, text: &str) -> Result<(), EditError> {
        self.check_range(range.clone())?;
        let syntax_edit = self.describe_edit(range.clone(), text);
        let before_cursor = self.cursor;
        let before_selection = self.selection;
        let removed = self.rope.slice(range.clone()).to_string();
        self.rope.remove(range.clone());
        self.rope.insert(range.start, text);
        let inserted_chars = text.chars().count();
        self.cursor.char_index = range.start + inserted_chars;
        self.selection = None;
        self.undo.push(EditRecord {
            before_id: self.state_id,
            after_id: self.revision + 1,
            range_before: range,
            removed,
            inserted: text.to_owned(),
            cursor_before: before_cursor,
            cursor_after: self.cursor,
            selection_before: before_selection,
            selection_after: self.selection,
        });
        self.state_id = self.revision + 1;
        self.redo.clear();
        self.pending_edits.push(syntax_edit);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.pop() else {
            return false;
        };
        let inserted_len = edit.inserted.chars().count();
        let current_range = edit.range_before.start..edit.range_before.start + inserted_len;
        let syntax_edit = self.describe_edit(current_range.clone(), &edit.removed);
        self.rope.remove(current_range);
        self.rope.insert(edit.range_before.start, &edit.removed);
        self.cursor = edit.cursor_before;
        self.selection = edit.selection_before;
        self.state_id = edit.before_id;
        self.redo.push(edit);
        self.pending_edits.push(syntax_edit);
        self.revision = self.revision.saturating_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(edit) = self.redo.pop() else {
            return false;
        };
        let removed_len = edit.removed.chars().count();
        let current_range = edit.range_before.start..edit.range_before.start + removed_len;
        let syntax_edit = self.describe_edit(current_range.clone(), &edit.inserted);
        self.rope.remove(current_range);
        self.rope.insert(edit.range_before.start, &edit.inserted);
        self.cursor = edit.cursor_after;
        self.selection = edit.selection_after;
        self.state_id = edit.after_id;
        self.undo.push(edit);
        self.pending_edits.push(syntax_edit);
        self.revision = self.revision.saturating_add(1);
        true
    }

    pub fn save(&mut self) -> Result<(), EditError> {
        let path = self.path.clone().ok_or(EditError::NoPath)?;
        self.save_as(path)
    }

    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<(), EditError> {
        let save = self.prepare_save(path.as_ref().to_owned());
        save.write()?;
        self.finish_save(save);
        Ok(())
    }

    pub fn prepare_save(&self, path: PathBuf) -> DocumentSave {
        let baseline = if self.path() == Some(&path) {
            self.baseline.clone()
        } else {
            None
        };
        DocumentSave {
            path,
            text: self.rope.clone(),
            state_id: self.state_id,
            baseline,
        }
    }

    pub fn finish_save(&mut self, saved: DocumentSave) {
        self.path = Some(saved.path);
        self.baseline = Some(saved.text);
        self.saved_id = saved.state_id;
    }

    /// Compare snapshots off the UI thread. A change touching the same
    /// original lines on both sides needs a manual decision.
    pub fn baseline_snapshot(&self) -> Option<Rope> {
        self.baseline.clone()
    }

    pub fn merge_disk(&mut self, disk: String, merged: &str) -> Result<(), EditError> {
        self.replace(0..self.len_chars(), merged)?;
        self.baseline = Some(Rope::from_str(&disk));
        // An undo from the merge must never appear saved against the old base.
        self.saved_id = if disk == merged {
            self.state_id
        } else {
            u64::MAX
        };
        Ok(())
    }

    pub fn is_large(&self) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|r| r.len_bytes() > READ_ONLY_BYTES)
    }

    pub fn reload_if_clean(&mut self, mut other: Self) -> bool {
        if self.is_dirty()
            || other.path != self.path
            || (self.baseline.is_some() && self.rope == other.rope)
        {
            return false;
        }
        other.cursor.char_index = self.cursor.char_index.min(other.len_chars());
        other.revision = self.revision.saturating_add(1);
        *self = other;
        true
    }

    pub fn completion_context(&self) -> (String, String) {
        let cursor = self.cursor.char_index;
        (
            self.rope
                .slice(cursor.saturating_sub(4000)..cursor)
                .to_string(),
            self.rope
                .slice(cursor..(cursor + 2000).min(self.len_chars()))
                .to_string(),
        )
    }

    pub fn search(&self, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let Ok(needle) = regex::RegexBuilder::new(&regex::escape(query))
            .case_insensitive(!case_sensitive)
            .build()
        else {
            return Vec::new();
        };
        let text = self.text();
        needle
            .find_iter(&text)
            .map(|hit| SearchMatch {
                char_range: self.rope.byte_to_char(hit.start())..self.rope.byte_to_char(hit.end()),
                line: self.rope.byte_to_line(hit.start()),
            })
            .collect()
    }

    pub fn line_col_for_char(&self, char_index: usize) -> Result<(usize, usize), EditError> {
        self.check_range(char_index..char_index)?;
        let line = self.rope.char_to_line(char_index);
        Ok((line, char_index - self.rope.line_to_char(line)))
    }

    pub fn char_for_line_col(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.rope.len_lines().saturating_sub(1));
        let start = self.rope.line_to_char(line);
        let line_len = self.rope.line(line).len_chars();
        start + column.min(line_len.saturating_sub(usize::from(line + 1 < self.rope.len_lines())))
    }

    fn describe_edit(&self, range: Range<usize>, inserted: &str) -> BufferEdit {
        let start_byte = self.rope.char_to_byte(range.start);
        let old_end_byte = self.rope.char_to_byte(range.end);
        let start_position = self.point_for_char(range.start);
        let old_end_position = self.point_for_char(range.end);
        let mut new_end_position = start_position;
        let mut line_start = 0;
        for (index, byte) in inserted.bytes().enumerate() {
            if byte == b'\n' {
                new_end_position.row += 1;
                line_start = index + 1;
            }
        }
        if new_end_position.row == start_position.row {
            new_end_position.column += inserted.len();
        } else {
            new_end_position.column = inserted.len() - line_start;
        }
        BufferEdit {
            start_byte,
            old_end_byte,
            new_end_byte: start_byte + inserted.len(),
            start_position,
            old_end_position,
            new_end_position,
        }
    }

    fn point_for_char(&self, char_index: usize) -> TextPoint {
        let row = self.rope.char_to_line(char_index);
        let line_start = self.rope.line_to_char(row);
        TextPoint {
            row,
            column: self.rope.char_to_byte(char_index) - self.rope.char_to_byte(line_start),
        }
    }

    fn check_range(&self, range: Range<usize>) -> Result<(), EditError> {
        let start = range.start.min(range.end);
        let end = range.start.max(range.end);
        if end > self.len_chars() {
            return Err(EditError::OutOfBounds {
                start,
                end,
                len: self.len_chars(),
            });
        }
        Ok(())
    }
}

/// Unified comparison plus an optional clean three-way line merge.
pub fn compare_document(base: &str, local: &str, disk: &str) -> (String, Option<String>) {
    use similar::{ChangeTag, TextDiff};
    let diff = |a, b| {
        TextDiff::configure()
            .timeout(std::time::Duration::from_millis(300))
            .diff_lines(a, b)
    };
    let mut preview = String::new();
    for change in diff(local, disk)
        .iter_all_changes()
        .filter(|c| c.tag() != ChangeTag::Equal)
        .take(80)
    {
        preview.push(if change.tag() == ChangeTag::Delete {
            '-'
        } else {
            '+'
        });
        preview.extend(change.value().trim_end().chars().take(140));
        preview.push('\n');
    }
    let lines = |s: &str| {
        s.split_inclusive('\n')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let mut original = lines(base);
    let mut edits = vec![];
    for text in [local, disk] {
        let modified = lines(text);
        for op in diff(base, text).ops() {
            if op.tag() != similar::DiffTag::Equal {
                edits.push((op.old_range(), modified[op.new_range()].to_vec()));
            }
        }
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    edits.dedup();
    for pair in edits.windows(2) {
        let (a, b) = (&pair[0].0, &pair[1].0);
        if a.end > b.start || a.start == b.start {
            return (preview, None);
        }
    }
    for (range, replacement) in edits.into_iter().rev() {
        original.splice(range, replacement);
    }
    (preview, Some(original.concat()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_edit_uses_character_offsets() {
        let mut b = EditorBuffer::new("a中文b");
        b.set_cursor(1).unwrap();
        b.insert("好").unwrap();
        assert_eq!(b.text(), "a好中文b");
        assert_eq!(b.cursor().char_index, 2);
    }

    #[test]
    fn selection_replace_undo_redo_preserves_state() {
        let mut b = EditorBuffer::new("one two three");
        b.set_selection(4, 7).unwrap();
        b.insert("TWO").unwrap();
        assert_eq!(b.text(), "one TWO three");
        assert!(b.undo());
        assert_eq!(b.text(), "one two three");
        assert_eq!(b.selected_text().as_deref(), Some("two"));
        assert!(b.redo());
        assert_eq!(b.text(), "one TWO three");
    }

    #[test]
    fn search_case_and_cjk() {
        let b = EditorBuffer::new("Hello hello\n中文 中文\n");
        assert_eq!(b.search("hello", true).len(), 1);
        assert_eq!(b.search("hello", false).len(), 2);
        assert_eq!(b.search("中文", true).len(), 2);
        assert_eq!(b.search("中文", true)[0].line, 1);
    }

    #[test]
    fn save_roundtrip_and_dirty_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.txt");
        let mut b = EditorBuffer::new("a");
        b.set_cursor(1).unwrap();
        b.insert("b").unwrap();
        assert!(b.is_dirty());
        b.save_as(&path).unwrap();
        assert!(!b.is_dirty());
        assert_eq!(EditorBuffer::open(&path).unwrap().text(), "ab");
    }

    #[test]
    fn conflict_or_failed_save_never_changes_user_or_disk_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.rs");
        std::fs::write(&path, "before").unwrap();
        let mut editor = EditorBuffer::open(&path).unwrap();
        editor.insert("中文").unwrap();
        let intent = editor.prepare_save(path.clone());
        std::fs::write(&path, "agent").unwrap();
        assert!(intent.write().is_err());
        assert!(editor.save().is_err());
        assert!(editor.save_as(dir.path()).is_err());
        assert_eq!(editor.path(), Some(path.as_path()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "agent");
        assert!(editor.is_dirty());
        assert!(!editor.reload_if_clean(EditorBuffer::open(&path).unwrap()));
        let copy = dir.path().join("copy");
        editor.save_as(&copy).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "中文before");
        editor.insert("x").unwrap();
        assert!(editor.undo());
        assert!(!editor.is_dirty());
        std::fs::write(&copy, "new").unwrap();
        assert!(editor.reload_if_clean(EditorBuffer::open(&copy).unwrap()));
        assert_eq!(editor.text(), "new");
    }

    #[test]
    fn read_only_and_late_save_are_safe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        let mut b = EditorBuffer::new("a");
        let pending = b.prepare_save(path.clone());
        b.insert("x").unwrap();
        pending.write().unwrap();
        b.finish_save(pending);
        assert!(b.is_dirty());
        let old = path.metadata().unwrap().permissions();
        let mut locked = old.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&path, locked).unwrap();
        assert!(b.save().is_err());
        std::fs::set_permissions(&path, old).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a");
    }

    #[test]
    fn search_and_completion_keep_original_unicode_offsets() {
        let mut b = EditorBuffer::new("İ 中hello");
        assert_eq!(b.search("HELLO", false)[0].char_range, 3..8);
        b = EditorBuffer::new(&"😀".repeat(10000));
        b.set_cursor(5000).unwrap();
        let (left, right) = b.completion_context();
        assert_eq!((left.chars().count(), right.chars().count()), (4000, 2000));
    }

    #[test]
    fn five_mib_keystroke_and_completion_samples() {
        let mut b = EditorBuffer::new(&"const 名称 = 123;\n".repeat(270_000));
        assert!(b.rope().len_bytes() >= 5 * 1024 * 1024);
        b.set_cursor(b.len_chars() / 2).unwrap();
        let mut edits = Vec::new();
        let mut prep = Vec::new();
        for _ in 0..1000 {
            let t = std::time::Instant::now();
            b.insert("0").unwrap();
            edits.push(t.elapsed());
            let t = std::time::Instant::now();
            std::hint::black_box(b.completion_context());
            prep.push(t.elapsed());
        }
        edits.sort_unstable();
        prep.sort_unstable();
        println!(
            "5 MiB, 1000 samples: rope edit p95 {:?}, completion prep p95 {:?}",
            edits[949], prep[949]
        );
        assert_eq!(b.take_pending_edits().len(), 1000);
    }

    #[test]
    fn line_column_conversion() {
        let b = EditorBuffer::new("abc\n中文\n");
        assert_eq!(b.line_col_for_char(5).unwrap(), (1, 1));
        assert_eq!(b.char_for_line_col(1, 1), 5);
    }

    #[test]
    fn viewport_text_reads_only_requested_lines_from_large_document() {
        let source = (0..100_000)
            .map(|line| format!("line {line:06}\n"))
            .collect::<String>();
        let b = EditorBuffer::new(&source);
        let viewport = b.text_for_lines(50_000..50_003);
        assert_eq!(viewport.start_line, 50_000);
        assert_eq!(viewport.text, "line 050000\nline 050001\nline 050002\n");
        assert!(viewport.text.len() < 100);
        assert_eq!(viewport.start_byte, "line 000000\n".len() * 50_000);
    }

    #[test]
    fn records_ordered_byte_and_point_edits_for_incremental_parsing() {
        let mut b = EditorBuffer::new("fn main() {\n    println!(\"hi\");\n}\n");
        b.set_cursor(12).unwrap();
        b.insert("// 中文\n").unwrap();
        b.insert("let x = 1;\n").unwrap();
        let edits = b.take_pending_edits();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].start_position, TextPoint { row: 1, column: 0 });
        assert_eq!(edits[0].new_end_position, TextPoint { row: 2, column: 0 });
        assert_eq!(edits[1].start_position, TextPoint { row: 2, column: 0 });
    }
}

#[test]
fn merge_respects_unicode_overlap_and_undo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("merge.txt");
    let base = "一\n二\n三\n";
    let disk = "一\n二\n外部\n";
    std::fs::write(&path, base).unwrap();
    let mut e = EditorBuffer::open(&path).unwrap();
    e.replace(0..1, "我的").unwrap();
    assert!(compare_document(base, &e.text(), "他们\n二\n三\n")
        .1
        .is_none());
    let (_, result) = compare_document(base, &e.text(), disk);
    std::fs::write(&path, disk).unwrap();
    e.merge_disk(disk.into(), &result.unwrap()).unwrap();
    assert_eq!(e.text(), "我的\n二\n外部\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), disk);
    e.save().unwrap();
    assert!(e.undo());
    assert!(e.is_dirty());
}
