use crate::{DirEntry, FileSystem, FsError, Metadata, MetadataUpdate, NodeId, NodeKind};
use alloc::{boxed::Box, collections::{BTreeMap, VecDeque}, string::String, vec::Vec};

/// Identifies a filesystem registration in the VFS that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FsId(u64);

const MAX_SYMLINK_DEPTH: usize = 16;

/// Identifies an open file in the VFS that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileDescriptor(u64);

struct OpenFile {
    fs_id: FsId,
    node: NodeId,
    offset: usize,
}

/// Position from which to calculate the new file offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekFrom {
    /// Seek from the beginning of the file.
    Start,
    /// Seek relative to the current position.
    Current,

    /// Seek relative to the end of the file.
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    InvalidPath,
    PrefixAlreadyRegistered,
    UnknownFileSystem,
    NotMounted,
    IdentifierExhausted,
    InvalidDescriptor,
    Busy,
    InvalidBackendResult,
    Fs(FsError),
    InvalidSeek,
}

impl From<FsError> for VfsError {
    fn from(error: FsError) -> Self {
        Self::Fs(error)
    }
}

impl core::fmt::Display for VfsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("invalid absolute path"),
            Self::PrefixAlreadyRegistered => f.write_str("prefix already registered"),
            Self::UnknownFileSystem => f.write_str("unknown filesystem"),
            Self::NotMounted => f.write_str("prefix is not mounted"),
            Self::IdentifierExhausted => f.write_str("VFS handles exhausted"),
            Self::InvalidDescriptor => f.write_str("invalid file descriptor"),
            Self::Busy => f.write_str("filesystem has open files"),
            Self::InvalidBackendResult => f.write_str("filesystem returned an invalid byte count"),
            Self::Fs(error) => error.fmt(f),
            Self::InvalidSeek => f.write_str("invalid seek"),
        }
    }
}
impl core::error::Error for VfsError {}

type Result<T> = core::result::Result<T, VfsError>;

struct Path {
    name: String,
    directory: bool,
}
impl Path {
    /// Normalizes path before choosing a FS, but does not check that the path
    /// exists in the FS.
    ///
    /// Requires an absolute path, and does not allow null bytes. Rejects any `..`
    /// component. Repeated `/` and `.` are normalized.
    fn parse(input: &str) -> Result<Self> {
        if !input.starts_with('/') || input.contains('\0') {
            return Err(VfsError::InvalidPath);
        }

        let mut name = String::new();
        for component in input.split('/') {
            match component {
                "" | "." => continue,
                ".." => return Err(VfsError::InvalidPath),
                _ => {
                    name.push('/');
                    name.push_str(component);
                }
            }
        }

        if name.is_empty() {
            name.push('/');
        }

        Ok(Self {
            name,
            directory: input.ends_with('/') || matches!(input.rsplit('/').next(), Some(".")),
        })
    }
}

fn format_path(components: &[String]) -> String {
    if components.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for part in components {
        out.push('/');
        out.push_str(part);
    }
    out
}

fn push_front_components(pending: &mut VecDeque<String>, target: &str) -> Result<bool> {
    if target.is_empty() || target.contains('\0') {
        return Err(VfsError::InvalidPath);
    }
    let requires_directory =
        target.ends_with('/') || matches!(target.rsplit('/').next(), Some("."));
    for part in target
        .rsplit('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        pending.push_front(String::from(part));
    }
    Ok(requires_directory)
}

struct Registration {
    prefix: String,
    fs: Box<dyn FileSystem>,
}

#[derive(Default)]
pub struct Vfs {
    registrations: BTreeMap<FsId, Registration>,
    mounts: BTreeMap<String, Vec<FsId>>,
    next_id: u64,
    open_files: BTreeMap<FileDescriptor, OpenFile>,
    next_fd: u64,
}
impl Vfs {
    pub fn new() -> Self {
        Self::default()
    }

    fn insert_registration(&mut self, prefix: String, fs: Box<dyn FileSystem>) -> Result<FsId> {
        if fs.metadata(fs.root())?.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }

        let next = self
            .next_id
            .checked_add(1)
            .ok_or(VfsError::IdentifierExhausted)?;

        let id = FsId(self.next_id);
        self.registrations.insert(
            id,
            Registration {
                prefix: prefix.clone(),
                fs,
            },
        );
        self.mounts.entry(prefix).or_default().push(id);
        self.next_id = next;

        Ok(id)
    }

    /// Registers FS under `prefix`, which must be absolute and not yet mounted.
    pub fn register(&mut self, prefix: &str, fs: Box<dyn FileSystem>) -> Result<FsId> {
        let prefix = Path::parse(prefix)?.name;

        if self.mounts.contains_key(&prefix) {
            return Err(VfsError::PrefixAlreadyRegistered);
        }

        self.insert_registration(prefix, fs)
    }

    /// Mounts FS on top of the mount stack for `prefix`.
    pub fn mount_over(&mut self, prefix: &str, fs: Box<dyn FileSystem>) -> Result<FsId> {
        let prefix = Path::parse(prefix)?.name;
        self.insert_registration(prefix, fs)
    }

    /// Unmounts the top filesystem from the mount stack for `prefix`.
    pub fn unmount(&mut self, prefix: &str) -> Result<FsId> {
        let prefix = Path::parse(prefix)?.name;
        let id = self
            .mounts
            .get(&prefix)
            .and_then(|stack| stack.last().copied())
            .ok_or(VfsError::NotMounted)?;

        self.unregister(id)?;
        Ok(id)
    }

    /// Returns filesystem IDs mounted at `prefix` from bottom to top.
    pub fn mount_stack(&self, prefix: &str) -> Result<Vec<FsId>> {
        let prefix = Path::parse(prefix)?.name;
        Ok(self.mounts.get(&prefix).cloned().unwrap_or_default())
    }

    /// Returns whether `id` is currently the active (top) mount for its prefix.
    pub fn is_active_mount(&self, id: FsId) -> bool {
        let Some(entry) = self.registrations.get(&id) else {
            return false;
        };
        self.mounts
            .get(&entry.prefix)
            .and_then(|stack| stack.last())
            .copied()
            == Some(id)
    }

    /// Lists registered filesystems and their prefixes in registration order.
    pub fn registered_prefixes(&self) -> impl Iterator<Item = (FsId, &str)> + '_ {
        self.registrations
            .iter()
            .map(|(&id, entry)| (id, entry.prefix.as_str()))
    }

    pub fn unregister(&mut self, id: FsId) -> Result<()> {
        if !self.registrations.contains_key(&id) {
            return Err(VfsError::UnknownFileSystem);
        }

        if self.open_files.values().any(|file| file.fs_id == id) {
            return Err(VfsError::Busy);
        }
        
        let removed = self
            .registrations
            .remove(&id)
            .ok_or(VfsError::UnknownFileSystem)?;

        if let Some(stack) = self.mounts.get_mut(&removed.prefix) {
            stack.retain(|&entry_id| entry_id != id);
            if stack.is_empty() {
                self.mounts.remove(&removed.prefix);
            }
        }

        Ok(())
    }

    fn match_mount_id(&self, path: &str) -> Result<(FsId, usize)> {
        self.mounts
            .iter()
            .filter(|(prefix, stack)| {
                !stack.is_empty()
                    && (prefix.as_str() == "/"
                        || path == prefix.as_str()
                        || path
                            .strip_prefix(prefix.as_str())
                            .is_some_and(|tail| tail.starts_with('/')))
            })
            .max_by_key(|(prefix, _)| prefix.len())
            .and_then(|(prefix, stack)| {
                let id = *stack.last()?;
                let depth = if prefix == "/" {
                    0
                } else {
                    prefix.split('/').filter(|p| !p.is_empty()).count()
                };
                Some((id, depth))
            })
            .ok_or_else(|| FsError::NotFound.into())
    }

    fn resolve_node(
        &self,
        path: &Path,
        follow_last: bool,
    ) -> Result<(FsId, &dyn FileSystem, NodeId)> {
        let mut resolved: Vec<String> = Vec::new();
        let mut pending: VecDeque<String> = path
            .name
            .split('/')
            .filter(|part| !part.is_empty())
            .map(String::from)
            .collect();
        let mut symlink_depth = 0usize;
        let mut require_directory = false;

        let (mut fs_id, prefix_depth) = self.match_mount_id(&path.name)?;
        for _ in 0..prefix_depth {
            if let Some(part) = pending.pop_front() {
                resolved.push(part);
            }
        }
        let mut fs = self
            .registrations
            .get(&fs_id)
            .ok_or(VfsError::UnknownFileSystem)?
            .fs
            .as_ref();
        let mut node = fs.root();

        while let Some(component) = pending.pop_front() {
            if component == "." || component.is_empty() {
                continue;
            }

            if component == ".." {
                resolved.pop();
                let parent_path = format_path(&resolved);
                let (new_fs_id, new_prefix_depth) = self.match_mount_id(&parent_path)?;
                fs_id = new_fs_id;
                fs = self
                    .registrations
                    .get(&fs_id)
                    .ok_or(VfsError::UnknownFileSystem)?
                    .fs
                    .as_ref();
                node = fs.root();
                for part in &resolved[new_prefix_depth..] {
                    if fs.metadata(node)?.kind != NodeKind::Directory {
                        return Err(FsError::NotDirectory.into());
                    }
                    node = fs.lookup(node, part)?;
                }
                continue;
            }

            if fs.metadata(node)?.kind != NodeKind::Directory {
                return Err(FsError::NotDirectory.into());
            }
            let next_node = fs.lookup(node, &component)?;
            let next_meta = fs.metadata(next_node)?;
            let should_follow =
                next_meta.kind == NodeKind::Symlink && (!pending.is_empty() || follow_last || require_directory);

            if should_follow {
                symlink_depth += 1;
                if symlink_depth > MAX_SYMLINK_DEPTH {
                    return Err(FsError::TooManySymlinks.into());
                }
                let was_last = pending.is_empty();
                let target = fs.read_link(next_node)?;
                if target.starts_with('/') {
                    resolved.clear();
                    let target_requires_dir = push_front_components(&mut pending, &target)?;
                    if was_last {
                        require_directory |= target_requires_dir;
                    }

                    let leading: Vec<String> = pending
                        .iter()
                        .take_while(|part| part.as_str() != "..")
                        .cloned()
                        .collect();
                    let candidate = format_path(&leading);
                    let (new_fs_id, new_prefix_depth) = self.match_mount_id(&candidate)?;
                    fs_id = new_fs_id;
                    fs = self
                        .registrations
                        .get(&fs_id)
                        .ok_or(VfsError::UnknownFileSystem)?
                        .fs
                        .as_ref();
                    node = fs.root();
                    for _ in 0..new_prefix_depth {
                        if let Some(part) = pending.pop_front() {
                            resolved.push(part);
                        }
                    }
                } else {
                    let target_requires_dir = push_front_components(&mut pending, &target)?;
                    if was_last {
                        require_directory |= target_requires_dir;
                    }
                }
                continue;
            }

            resolved.push(component);
            node = next_node;
        }

        if require_directory && fs.metadata(node)?.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }
        
        Ok((fs_id, fs, node))
    }

    /// Finds the FS and node for the given normalized path, following symlinks.
    fn resolve(&self, path: &Path) -> Result<(FsId, &dyn FileSystem, NodeId)> {
        self.resolve_node(path, true)
    }

    /// Returns metadata without following a trailing symbolic link (unless the
    /// path ends with `/` or `/.`).
    pub fn symlink_metadata(&self, path: &str) -> Result<Metadata> {
        let path = Path::parse(path)?;
        let (_, fs, node) = self.resolve_node(&path, path.directory)?;
        let metadata = fs.metadata(node)?;

        if path.directory && metadata.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }

        Ok(metadata)
    }

    /// Returns the target path stored in a symbolic link.
    pub fn read_link(&self, path: &str) -> Result<String> {
        let path = Path::parse(path)?;
        let (_, fs, node) = self.resolve_node(&path, path.directory)?;
        Ok(fs.read_link(node)?)
    }

    /// Returns metadata for the given absolute path.
    pub fn metadata(&self, path: &str) -> Result<Metadata> {
        let path = Path::parse(path)?;

        let (_, fs, node) = self.resolve(&path)?;
        let metadata = fs.metadata(node)?;

        // trailing "/" requires a directory, however a directory doesnt require a trailing "/"
        if path.directory && metadata.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }

        Ok(metadata)
    }

    /// Lists the entries of a directory.
    pub fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>> {
        let path = Path::parse(path)?;
        let (_, fs, node) = self.resolve(&path)?;
        Ok(fs.read_dir(node)?)
    }

    /// Updates selected metadata fields for the given absolute path.
    pub fn set_metadata(&mut self, path: &str, update: MetadataUpdate) -> Result<()> {
        let path = Path::parse(path)?;
        let (fs_id, fs, node) = self.resolve(&path)?;

        if path.directory && fs.metadata(node)?.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }

        let entry = self
            .registrations
            .get_mut(&fs_id)
            .ok_or(VfsError::UnknownFileSystem)?;
        entry.fs.set_metadata(node, update)?;
        Ok(())
    }

    /// Opens a regular file with an independent read position, initially equal
    /// to zero.
    pub fn open(&mut self, path: &str) -> Result<FileDescriptor> {
        let path = Path::parse(path)?;
        let (fs_id, fs, node) = self.resolve(&path)?;
        let metadata = fs.metadata(node)?;

        if metadata.kind == NodeKind::Directory {
            return Err(FsError::IsDirectory.into());
        }
        if path.directory {
            return Err(FsError::NotDirectory.into());
        }

        let next = self
            .next_fd
            .checked_add(1)
            .ok_or(VfsError::IdentifierExhausted)?;

        let fd = FileDescriptor(self.next_fd);
        self.open_files.insert(
            fd,
            OpenFile {
                fs_id,
                node,
                offset: 0,
            },
        );

        self.next_fd = next;
        Ok(fd)
    }

    /// Reads from the current position.
    ///
    /// On error, the position remains unchanged.
    pub fn read(&mut self, fd: FileDescriptor, buffer: &mut [u8]) -> Result<usize> {
        let file = self
            .open_files
            .get_mut(&fd)
            .ok_or(VfsError::InvalidDescriptor)?;

        let fs = &self
            .registrations
            .get(&file.fs_id)
            .ok_or(VfsError::UnknownFileSystem)?
            .fs;

        let count = fs.read(file.node, file.offset, buffer)?;
        if count > buffer.len() {
            return Err(VfsError::InvalidBackendResult);
        }

        let offset = file
            .offset
            .checked_add(count)
            .ok_or(FsError::SizeOverflow)?;
        file.offset = offset;

        Ok(count)
    }

    /// Closes one open file.
    pub fn close(&mut self, fd: FileDescriptor) -> Result<()> {
        self.open_files
            .remove(&fd)
            .map(|_| ())
            .ok_or(VfsError::InvalidDescriptor)
    }

    pub fn lseek(&mut self, fd: FileDescriptor, offset: isize, whence: SeekFrom) -> Result<usize> {
        let file = self
            .open_files
            .get_mut(&fd)
            .ok_or(VfsError::InvalidDescriptor)?;

        let fs = &self
            .registrations
            .get(&file.fs_id)
            .ok_or(VfsError::UnknownFileSystem)?
            .fs;

        let metadata = fs.metadata(file.node)?;

        // weird stuff because OpenFile offset is unsigned
        let base = match whence {
            SeekFrom::Start => 0i128,
            SeekFrom::Current => file.offset as i128,
            SeekFrom::End => metadata.size as i128,
        };

        let new_offset = base + offset as i128;

        if new_offset < 0 || new_offset > usize::MAX as i128 {
            return Err(VfsError::InvalidSeek);
        }

        let new_offset = new_offset as usize;

        file.offset = new_offset;

        Ok(new_offset)
    }
}

#[cfg(test)]
#[path = "vfs_tests.rs"]
mod tests;
