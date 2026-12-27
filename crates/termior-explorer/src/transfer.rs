//! Local Explorer transfers. Clipboard files may come from outside the
//! project. Moves, outputs and undo always stay within the authorized root.
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{self, Error, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Debug, Default)]
pub struct Transfer {
    pub moved: Vec<(PathBuf, PathBuf)>,
    copies: Vec<(PathBuf, Option<[u8; 32]>)>,
}

fn invalid(path: &Path) -> Error {
    Error::new(ErrorKind::InvalidInput, path.display().to_string())
}

fn digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    use std::io::Read;
    let mut input = fs::File::open(path)?;
    let mut buf = [0; 16384];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}

fn under(root: &Path, path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_symlink() || !path.canonicalize()?.starts_with(root) {
        return Err(invalid(path));
    }
    Ok(())
}

fn name_for(source: &Path, dir: &Path, keep_both: bool) -> io::Result<Option<PathBuf>> {
    let name = source.file_name().ok_or_else(|| invalid(source))?;
    let target = dir.join(name);
    if !target.try_exists()? {
        return Ok(Some(target));
    }
    if !keep_both {
        return Ok(None);
    }
    for i in 2..=10000 {
        let mut name = source
            .file_stem()
            .ok_or_else(|| invalid(source))?
            .to_owned();
        name.push(format!(" ({i})"));
        if let Some(ext) = source.extension() {
            name.push(".");
            name.push(ext);
        }
        let candidate = dir.join(name);
        if !candidate.try_exists()? {
            return Ok(Some(candidate));
        }
    }
    Err(invalid(&target))
}

pub fn conflicts(paths: &[PathBuf], dir: &Path) -> bool {
    let mut seen = HashSet::new();
    paths.iter().any(|p| {
        p.file_name()
            .is_none_or(|name| !seen.insert(name.to_ascii_lowercase()) || dir.join(name).exists())
    })
}

impl Transfer {
    /// Move endpoints and copy destinations change both on paste and undo.
    pub fn changes(&self) -> crate::WorkspaceChanges {
        crate::WorkspaceChanges::structural(
            self.moved
                .iter()
                .flat_map(|(from, to)| [from, to])
                .chain(self.copies.iter().map(|(path, _)| path))
                .cloned(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.copies.is_empty()
    }

    fn copy(&mut self, src: &Path, dst: &Path) -> io::Result<()> {
        let meta = src.symlink_metadata()?;
        if meta.is_file() {
            let mut input = fs::File::open(src)?;
            let mut output = fs::File::create_new(dst)?;
            if let Err(e) = io::copy(&mut input, &mut output).and_then(|_| output.sync_all()) {
                drop(output);
                let _ = fs::remove_file(dst);
                return Err(e);
            }
            self.copies.push((dst.to_owned(), Some(digest(dst)?)));
        } else if meta.is_dir() && !meta.is_symlink() {
            fs::create_dir(dst)?;
            self.copies.push((dst.to_owned(), None));
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                self.copy(&entry.path(), &dst.join(entry.file_name()))?;
            }
        } else {
            return Err(invalid(src));
        }
        Ok(())
    }

    pub fn run(
        root: &Path,
        paths: &[PathBuf],
        dir: &Path,
        cut: bool,
        keep_both: bool,
    ) -> io::Result<Self> {
        let base = root.canonicalize()?;
        under(&base, dir)?;
        let folder = dir.canonicalize()?;
        let mut done = Self::default();
        let result = (|| {
            for source in paths {
                let resolved = source.canonicalize()?;
                if resolved == base
                    || folder.starts_with(&resolved)
                    || source.symlink_metadata()?.is_symlink()
                {
                    return Err(invalid(source));
                }
                if paths
                    .iter()
                    .any(|other| other != source && source.starts_with(other))
                {
                    continue;
                }
                if cut {
                    under(&base, source)?;
                    if source.parent() == Some(dir) {
                        continue;
                    }
                }
                let Some(target) = name_for(source, dir, keep_both)? else {
                    continue;
                };
                if cut {
                    if target.symlink_metadata().is_ok() {
                        return Err(invalid(&target));
                    }
                    fs::rename(source, &target)?;
                    done.moved.push((source.clone(), target));
                } else {
                    done.copy(source, &target)?;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            done.undo(root)?;
            return Err(error);
        }
        Ok(done)
    }

    /// Never delete a changed copy, never replace an occupied original,
    /// and only remove directories that the transfer created and left empty.
    pub fn undo(&self, root: &Path) -> io::Result<()> {
        let base = root.canonicalize()?;
        for (src, dst) in &self.moved {
            under(&base, dst)?;
            under(&base, src.parent().ok_or_else(|| invalid(src))?)?;
            if src.symlink_metadata().is_ok() {
                return Err(invalid(src));
            }
        }
        for (path, hash) in &self.copies {
            under(&base, path)?;
            if let Some(expected) = hash {
                if digest(path)? != *expected {
                    return Err(invalid(path));
                }
            } else if fs::read_dir(path)?.any(|entry| {
                entry.is_err()
                    || entry.is_ok_and(|e| !self.copies.iter().any(|(p, _)| *p == e.path()))
            }) {
                return Err(invalid(path));
            }
        }
        for (src, dst) in self.moved.iter().rev() {
            fs::rename(dst, src)?;
        }
        for (path, hash) in self.copies.iter().rev() {
            if hash.is_some() {
                fs::remove_file(path)?;
            } else {
                fs::remove_dir(path)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn second_source_disappearing_rolls_back_the_first_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dest = root.join("dest");
        let src = root.join("tree");
        fs::create_dir(&dest).unwrap();
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file"), "original").unwrap();
        fs::write(dest.join("existing"), "protected").unwrap();
        for cut in [true, false] {
            let paths = [src.clone(), root.join("gone")];
            assert!(Transfer::run(root, &paths, &dest, cut, false).is_err());
            assert!(!dest.join("tree").exists());
            assert_eq!(fs::read_to_string(src.join("file")).unwrap(), "original");
            assert_eq!(
                fs::read_to_string(dest.join("existing")).unwrap(),
                "protected"
            );
        }
    }

    #[test]
    fn duplicate_names_folders_moves_and_non_destructive_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        let files: Vec<_> = ["a", "b"]
            .iter()
            .map(|n| {
                let d = root.join(n);
                fs::create_dir(&d).unwrap();
                let f = d.join("中文 ' test.txt");
                fs::write(&f, n).unwrap();
                f
            })
            .collect();
        assert!(conflicts(&files, &dest));
        let copies = Transfer::run(root, &files, &dest, false, true).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("中文 ' test (2).txt")).unwrap(),
            "b"
        );
        copies.undo(root).unwrap();
        let moved = Transfer::run(root, &files, &dest, true, true).unwrap();
        assert!(!files[0].exists());
        moved.undo(root).unwrap();
        assert!(files[0].exists());
        let copied = Transfer::run(root, &[root.join("a")], &dest, false, true).unwrap();
        fs::write(dest.join("a/中文 ' test.txt"), "other").unwrap();
        assert!(copied.undo(root).is_err());
        assert!(Transfer::run(root, std::slice::from_ref(&dest), &dest, false, true).is_err());
        let outside = tempfile::tempdir().unwrap();
        assert!(Transfer::run(root, &files, outside.path(), false, true).is_err());
    }
}
