//! 文件树可见行缓存。
//!
//! FileIndex 的条目按「目录优先 + 小写相对路径」排序，不能直接当作树用。
//! 这里按父目录把条目分组，组内沿用界面一直使用的相对路径字符串序，得到一棵
//! 真正的树；可见行按深度优先前序保存，展开或折叠一个目录只拼接它的子树，
//! 不再重扫整个索引。
//!
//! 与「按完整相对路径排序」相比，唯一的差别是子项现在总是紧跟在父目录之后：
//! 以前名字以目录名为前缀、且下一个字符排在路径分隔符之前的同级条目
//! （例如 src.rs、src-gen）会插在 src 和它的子项之间。

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use crate::index::FileEntry;

/// 父条目就是工作区根（虚拟节点，占用子表的最后一个槽位）。
const ROOT: u32 = u32::MAX - 1;
/// 父目录不在索引里，或条目不在根目录下：永远不显示。
const ORPHAN: u32 = u32::MAX;
/// 条目当前不可见（祖先未展开）。
const HIDDEN: u32 = u32::MAX;

/// 展开状态下的可见行，按深度优先前序保存条目下标。
#[derive(Debug, Default)]
pub struct VisibleRows {
    parent: Vec<u32>,
    depth: Vec<u32>,
    /// 压缩子表：children_start[i]..children_start[i + 1] 是条目 i 的子条目，
    /// 下标 len() 的槽位属于根节点。
    children_start: Vec<u32>,
    children: Vec<u32>,
    expanded: Vec<bool>,
    rows: Vec<u32>,
    row_of: Vec<u32>,
}

impl VisibleRows {
    /// 按当前展开状态建立缓存。is_expanded 只会对目录条目调用。
    pub fn build(entries: &[FileEntry], root: &Path, is_expanded: impl Fn(&Path) -> bool) -> Self {
        let count = entries.len();
        let mut parent = vec![ORPHAN; count];
        let mut directories: HashMap<&Path, u32> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if entry.is_dir {
                directories.insert(entry.path.as_path(), index as u32);
            }
        }
        for (index, entry) in entries.iter().enumerate() {
            if !entry.path.starts_with(root) {
                continue;
            }
            let Some(parent_path) = entry.path.parent() else {
                continue;
            };
            parent[index] = if parent_path == root {
                ROOT
            } else {
                directories.get(parent_path).copied().unwrap_or(ORPHAN)
            };
        }

        // 按父节点分桶，再把每个桶压成一段连续区间。
        let slots = count + 1;
        let mut children_start = vec![0u32; slots + 1];
        for &node in &parent {
            if node != ORPHAN {
                children_start[slot_of(node, count) + 1] += 1;
            }
        }
        for slot in 0..slots {
            children_start[slot + 1] += children_start[slot];
        }
        let mut children = vec![0u32; children_start[slots] as usize];
        let mut cursor = children_start.clone();
        for (index, &node) in parent.iter().enumerate() {
            if node == ORPHAN {
                continue;
            }
            let slot = slot_of(node, count);
            children[cursor[slot] as usize] = index as u32;
            cursor[slot] += 1;
        }
        for slot in 0..slots {
            let start = children_start[slot] as usize;
            let end = children_start[slot + 1] as usize;
            children[start..end].sort_unstable_by(|&a, &b| {
                entries[a as usize]
                    .relative
                    .cmp(&entries[b as usize].relative)
            });
        }

        // 深度由树本身推出，折叠时用它确定子树的结束位置。
        let mut depth = vec![0u32; count];
        let mut queue =
            children[children_start[count] as usize..children_start[count + 1] as usize].to_vec();
        let mut head = 0;
        while head < queue.len() {
            let node = queue[head] as usize;
            head += 1;
            for &child in
                &children[children_start[node] as usize..children_start[node + 1] as usize]
            {
                depth[child as usize] = depth[node] + 1;
                queue.push(child);
            }
        }

        let expanded: Vec<bool> = entries
            .iter()
            .map(|entry| entry.is_dir && is_expanded(&entry.path))
            .collect();

        let mut rows = Self {
            parent,
            depth,
            children_start,
            children,
            expanded,
            rows: Vec::new(),
            row_of: vec![HIDDEN; count],
        };
        let flattened = rows.flatten_from_root();
        rows.rows = flattened;
        rows.reindex(0);
        rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 可见行对应的条目下标，顺序即显示顺序。
    pub fn rows(&self) -> &[u32] {
        &self.rows
    }

    /// 条目当前的行号；不可见时为 None。
    pub fn row_of(&self, entry: usize) -> Option<usize> {
        match *self.row_of.get(entry)? {
            HIDDEN => None,
            row => Some(row as usize),
        }
    }

    /// 父条目下标；根级条目与不可达条目为 None。
    pub fn parent_of(&self, entry: usize) -> Option<usize> {
        match *self.parent.get(entry)? {
            ROOT | ORPHAN => None,
            parent => Some(parent as usize),
        }
    }

    /// 按显示顺序排列的子条目。
    pub fn children_of(&self, entry: usize) -> &[u32] {
        if self.children_start.get(entry).is_none() {
            return &[];
        }
        &self.children[self.children_range(entry)]
    }

    pub fn is_expanded(&self, entry: usize) -> bool {
        self.expanded.get(entry).copied().unwrap_or(false)
    }

    /// 展开目录，返回新插入的行区间。
    ///
    /// 目录已经展开、不可见或不在索引里时返回 None；不可见的目录仍会记下展开
    /// 状态，等它的祖先展开后一并显示。
    pub fn expand(&mut self, dir: usize) -> Option<Range<usize>> {
        if self.is_expanded(dir) {
            return None;
        }
        *self.expanded.get_mut(dir)? = true;
        let row = self.row_of(dir)?;
        let inserted = self.flatten(dir);
        let start = row + 1;
        let end = start + inserted.len();
        if !inserted.is_empty() {
            drop(self.rows.splice(start..start, inserted));
            self.reindex(start);
        }
        Some(start..end)
    }

    /// 折叠目录，返回被移除的条目（按行顺序）。
    ///
    /// 目录未展开、不在索引里或当前不可见时返回 None；不可见的目录仍会记下折叠
    /// 状态。折叠会连同已展开的后代一起收起，但保留它们的展开状态。
    pub fn collapse(&mut self, dir: usize) -> Option<Vec<u32>> {
        if !self.is_expanded(dir) {
            return None;
        }
        *self.expanded.get_mut(dir)? = false;
        let row = self.row_of(dir)?;
        let depth = *self.depth.get(dir)?;
        let mut end = row + 1;
        while end < self.rows.len() && self.depth[self.rows[end] as usize] > depth {
            end += 1;
        }
        let removed: Vec<u32> = self.rows.drain(row + 1..end).collect();
        for &entry in &removed {
            self.row_of[entry as usize] = HIDDEN;
        }
        self.reindex(row + 1);
        Some(removed)
    }

    fn children_range(&self, node: usize) -> Range<usize> {
        let start = self.children_start[node] as usize;
        let end = self.children_start[node + 1] as usize;
        start..end
    }

    fn flatten_from_root(&self) -> Vec<u32> {
        let count = self.parent.len();
        self.flatten(count)
    }

    /// 从 node（根节点用条目总数表示）出发按前序展开可见行。
    fn flatten(&self, node: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = self.children[self.children_range(node)]
            .iter()
            .rev()
            .copied()
            .collect();
        while let Some(child) = stack.pop() {
            out.push(child);
            if self.expanded[child as usize] {
                stack.extend(
                    self.children[self.children_range(child as usize)]
                        .iter()
                        .rev()
                        .copied(),
                );
            }
        }
        out
    }

    fn reindex(&mut self, from: usize) {
        for row in from..self.rows.len() {
            self.row_of[self.rows[row] as usize] = row as u32;
        }
    }
}

fn slot_of(node: u32, count: usize) -> usize {
    if node == ROOT {
        count
    } else {
        node as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::IconKind;
    use std::collections::HashSet;
    use std::path::PathBuf;

    fn entry(root: &Path, relative: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            path: root.join(relative),
            relative: relative.to_owned(),
            depth: relative.split('/').count().saturating_sub(1),
            is_dir,
            icon: if is_dir {
                IconKind::Folder
            } else {
                IconKind::File
            },
        }
    }

    fn index_of(entries: &[FileEntry], relative: &str) -> usize {
        entries
            .iter()
            .position(|entry| entry.relative == relative)
            .unwrap_or_else(|| panic!("missing entry {relative}"))
    }

    fn rows_of(rows: &VisibleRows, entries: &[FileEntry]) -> Vec<String> {
        rows.rows()
            .iter()
            .map(|&row| entries[row as usize].relative.clone())
            .collect()
    }

    fn sample(root: &Path) -> Vec<FileEntry> {
        // 顺序模拟索引的「目录优先」排序，与显示顺序无关。
        vec![
            entry(root, "docs", true),
            entry(root, "docs/guide.md", false),
            entry(root, "src", true),
            entry(root, "src/lib.rs", false),
            entry(root, "src/main.rs", false),
            entry(root, "src/nested", true),
            entry(root, "src/nested/deep.rs", false),
            entry(root, "Cargo.toml", false),
            entry(root, "readme.md", false),
            entry(root, "src.rs", false),
        ]
    }

    #[test]
    fn collapsed_tree_lists_root_children_in_path_order() {
        let root = Path::new("/ws");
        let entries = sample(root);
        let rows = VisibleRows::build(&entries, root, |_| false);
        assert_eq!(
            rows_of(&rows, &entries),
            ["Cargo.toml", "docs", "readme.md", "src", "src.rs"]
        );
        assert_eq!(rows.len(), 5);
        assert!(!rows.is_empty());
    }

    #[test]
    fn children_stay_directly_under_their_directory() {
        let root = Path::new("/ws");
        let entries = sample(root);
        let mut rows = VisibleRows::build(&entries, root, |_| false);
        let src = index_of(&entries, "src");
        let range = rows.expand(src).expect("src is visible");
        assert_eq!(range, 4..7);
        // src.rs 以前会排在 src 和它的子项之间，现在子项紧跟父目录。
        assert_eq!(
            rows_of(&rows, &entries),
            [
                "Cargo.toml",
                "docs",
                "readme.md",
                "src",
                "src/lib.rs",
                "src/main.rs",
                "src/nested",
                "src.rs"
            ]
        );
        assert_eq!(rows.row_of(index_of(&entries, "src/nested")), Some(6));
        assert_eq!(rows.parent_of(index_of(&entries, "src/main.rs")), Some(src));
        assert_eq!(rows.children_of(src).len(), 3);
    }

    #[test]
    fn collapse_removes_the_whole_subtree_and_keeps_nested_state() {
        let root = Path::new("/ws");
        let entries = sample(root);
        let mut rows = VisibleRows::build(&entries, root, |_| false);
        let src = index_of(&entries, "src");
        let nested = index_of(&entries, "src/nested");
        let _ = rows.expand(src);
        let _ = rows.expand(nested);
        assert_eq!(
            rows_of(&rows, &entries),
            [
                "Cargo.toml",
                "docs",
                "readme.md",
                "src",
                "src/lib.rs",
                "src/main.rs",
                "src/nested",
                "src/nested/deep.rs",
                "src.rs"
            ]
        );
        let removed = rows.collapse(src).expect("src was expanded");
        assert_eq!(removed.len(), 4);
        assert_eq!(rows.row_of(nested), None);
        assert!(rows.is_expanded(nested), "折叠父目录不改变子目录的展开状态");
        // 重新展开父目录时，仍处于展开状态的子目录一并恢复。
        let _ = rows.expand(src);
        assert_eq!(
            rows_of(&rows, &entries),
            [
                "Cargo.toml",
                "docs",
                "readme.md",
                "src",
                "src/lib.rs",
                "src/main.rs",
                "src/nested",
                "src/nested/deep.rs",
                "src.rs"
            ]
        );
    }

    #[test]
    fn expanding_a_hidden_directory_waits_for_its_ancestor() {
        let root = Path::new("/ws");
        let entries = sample(root);
        let mut rows = VisibleRows::build(&entries, root, |_| false);
        let src = index_of(&entries, "src");
        let nested = index_of(&entries, "src/nested");
        assert_eq!(rows.expand(nested), None);
        assert!(rows.is_expanded(nested));
        assert_eq!(rows.len(), 5);
        let _ = rows.expand(src);
        assert_eq!(
            rows.row_of(index_of(&entries, "src/nested/deep.rs")),
            Some(7)
        );
    }

    #[test]
    fn repeated_and_unknown_toggles_are_no_ops() {
        let root = Path::new("/ws");
        let entries = sample(root);
        let mut rows = VisibleRows::build(&entries, root, |_| false);
        let src = index_of(&entries, "src");
        assert!(rows.expand(src).is_some());
        assert_eq!(rows.expand(src), None);
        assert!(rows.collapse(src).is_some());
        assert_eq!(rows.collapse(src), None);
        assert_eq!(rows.expand(entries.len()), None);
        assert_eq!(rows.collapse(entries.len()), None);
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn unreachable_entries_never_show() {
        let root = Path::new("/ws");
        let mut entries = sample(root);
        // 父目录不在索引里。
        entries.push(entry(root, "ghost/child.rs", false));
        // 不在根目录下。
        entries.push(FileEntry {
            path: PathBuf::from("/elsewhere/outside.txt"),
            relative: "outside.txt".to_owned(),
            depth: 0,
            is_dir: false,
            icon: IconKind::File,
        });
        let rows = VisibleRows::build(&entries, root, |_| true);
        assert_eq!(
            rows_of(&rows, &entries),
            [
                "Cargo.toml",
                "docs",
                "docs/guide.md",
                "readme.md",
                "src",
                "src/lib.rs",
                "src/main.rs",
                "src/nested",
                "src/nested/deep.rs",
                "src.rs"
            ]
        );
        assert_eq!(rows.row_of(index_of(&entries, "ghost/child.rs")), None);
        assert_eq!(rows.row_of(index_of(&entries, "outside.txt")), None);
    }

    /// 从零重算的参照实现：按父路径分组，再按展开集合做前序遍历。
    fn reference(entries: &[FileEntry], root: &Path, expanded: &HashSet<PathBuf>) -> Vec<u32> {
        let mut by_parent: HashMap<&Path, Vec<u32>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if let Some(parent) = entry.path.parent() {
                by_parent.entry(parent).or_default().push(index as u32);
            }
        }
        for children in by_parent.values_mut() {
            children.sort_by(|&a, &b| {
                entries[a as usize]
                    .relative
                    .cmp(&entries[b as usize].relative)
            });
        }
        let mut out = Vec::new();
        let mut stack = by_parent.get(root).cloned().unwrap_or_default();
        stack.reverse();
        while let Some(node) = stack.pop() {
            out.push(node);
            if expanded.contains(&entries[node as usize].path) {
                let mut children = by_parent
                    .get(entries[node as usize].path.as_path())
                    .cloned()
                    .unwrap_or_default();
                children.reverse();
                stack.extend(children);
            }
        }
        out
    }

    fn synthetic(root: &Path) -> Vec<FileEntry> {
        let mut entries = Vec::new();
        let mut queue: Vec<(String, usize, u32)> = vec![(String::new(), 0, 7)];
        let mut seed = 0x2545_f491u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        while let Some((prefix, depth, fanout)) = queue.pop() {
            for slot in 0..fanout {
                let name = format!("{prefix}n{slot:02}");
                let is_dir = depth < 4 && next() % 3 != 0;
                entries.push(entry(root, &name, is_dir));
                if is_dir {
                    queue.push((format!("{name}/"), depth + 1, 1 + next() % 4));
                }
            }
        }
        entries
    }

    #[test]
    fn incremental_updates_match_a_full_rebuild() {
        let root = Path::new("/ws");
        let entries = synthetic(root);
        let directories: Vec<usize> = (0..entries.len())
            .filter(|&index| entries[index].is_dir)
            .collect();
        assert!(directories.len() > 20, "合成树需要足够多的目录");

        let mut expanded: HashSet<PathBuf> = HashSet::new();
        let mut rows = VisibleRows::build(&entries, root, |path| expanded.contains(path));
        let mut seed = 0x9e37_79b9u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        for step in 0..400 {
            let dir = directories[next() as usize % directories.len()];
            let path = entries[dir].path.clone();
            let now_expanded = if expanded.contains(&path) {
                expanded.remove(&path);
                let _ = rows.collapse(dir);
                false
            } else {
                expanded.insert(path);
                let _ = rows.expand(dir);
                true
            };
            assert_eq!(rows.is_expanded(dir), now_expanded);
            assert_eq!(
                rows.rows(),
                reference(&entries, root, &expanded).as_slice(),
                "step {step}: 增量结果与全量重算不一致"
            );
            for (row, &entry_index) in rows.rows().iter().enumerate() {
                assert_eq!(rows.row_of(entry_index as usize), Some(row));
            }
        }

        // 最后整体重建一次，确认两条路径收敛到同一状态。
        let rebuilt = VisibleRows::build(&entries, root, |path| expanded.contains(path));
        assert_eq!(rebuilt.rows(), rows.rows());
    }
}
