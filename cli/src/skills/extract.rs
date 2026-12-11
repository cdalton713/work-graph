use super::Result;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const FILE_LIMIT: usize = 5_000;
const ENTRY_LIMIT: usize = 2 * FILE_LIMIT;
const EXPANDED_LIMIT: u64 = 256 << 20;

struct Tree<'a> {
    root: &'a Path,
    files: usize,
    remaining: u64,
}

impl<'a> Tree<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: 0,
            remaining: EXPANDED_LIMIT,
        }
    }

    fn write(&mut self, path: &Path, directory: bool, data: impl Read) -> Result<()> {
        let output = self.root.join(path);
        if directory {
            fs::create_dir_all(output)?;
        } else {
            self.files += 1;
            if self.files > FILE_LIMIT || path.as_os_str().is_empty() {
                return Err("archive has too many files or an empty file path".into());
            }
            fs::create_dir_all(output.parent().ok_or("archive file has no parent")?)?;
            let mut file = File::create_new(output)?;
            let bytes = io::copy(&mut data.take(self.remaining + 1), &mut file)?;
            self.remaining = self
                .remaining
                .checked_sub(bytes)
                .ok_or("expanded archive size limit exceeded")?;
        }
        Ok(())
    }
}

fn relative(raw: &[u8]) -> Result<PathBuf> {
    let name = std::str::from_utf8(raw)?;
    if name.starts_with('/')
        || name.contains(['\\', ':', '\0'])
        || name.split('/').any(|part| part == "..")
    {
        return Err("unsafe archive path".into());
    }
    let path: PathBuf = name
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if path.as_os_str().is_empty() {
        return Err("empty archive path".into());
    }
    Ok(path)
}

pub(super) fn zip(root: &Path, data: File) -> Result<()> {
    let mut archive = zip::ZipArchive::new(data)?;
    if archive.len() > ENTRY_LIMIT {
        return Err("archive entry limit exceeded".into());
    }
    let mut tree = Tree::new(root);
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        let path = relative(file.name_raw())?;
        let directory = file.is_dir();
        let kind = file.unix_mode().unwrap_or_default() & 0o170000;
        if kind != 0 && kind != if directory { 0o040000 } else { 0o100000 } {
            return Err("archive entries must be regular files or folders".into());
        }
        tree.write(&path, directory, file)?;
    }
    Ok(())
}

pub(super) fn tar(root: &Path, data: File) -> Result<()> {
    let decoded = flate2::read::GzDecoder::new(data);
    let mut archive = tar::Archive::new(decoded.take(EXPANDED_LIMIT + 1));
    let mut tree = Tree::new(root);
    let mut prefix = None;
    for (index, entry) in archive.entries()?.enumerate() {
        if index == ENTRY_LIMIT {
            return Err("archive entry limit exceeded".into());
        }
        let entry = entry?;
        let path = relative(&entry.path_bytes())?;
        let kind = entry.header().entry_type();
        // A git archive can start with a PAX header giving the commit ID.
        // It describes the archive and does not become a file on disk.
        if index == 0 && kind.is_pax_global_extensions() {
            continue;
        }
        let mut components = path.iter();
        let top = components.next().ok_or("empty archive path")?;
        let expected = prefix.get_or_insert_with(|| top.to_owned());
        if top != expected {
            return Err("source archive must have one top-level folder".into());
        }
        if !kind.is_file() && !kind.is_dir() {
            return Err("archive entries must be regular files or folders".into());
        }
        tree.write(&components.collect::<PathBuf>(), kind.is_dir(), entry)?;
    }
    let mut decoded = archive.into_inner();
    io::copy(&mut decoded, &mut io::sink())?;
    if decoded.limit() == 0 {
        return Err("expanded archive size limit exceeded".into());
    }
    Ok(())
}
