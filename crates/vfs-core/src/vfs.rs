use crate::{DirEntry, FileSystem, FsError, Metadata, MetadataUpdate, NodeId, NodeKind};
use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};

/// Identifies a filesystem registration in the VFS that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FsId(u64);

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

struct Registration {
    prefix: String,
    fs: Box<dyn FileSystem>,
}

#[derive(Default)]
pub struct Vfs {
    registrations: BTreeMap<FsId, Registration>,
    next_id: u64,
    open_files: BTreeMap<FileDescriptor, OpenFile>,
    next_fd: u64,
}
impl Vfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers FS under `prefix`, which must be absolute.
    pub fn register(&mut self, prefix: &str, fs: Box<dyn FileSystem>) -> Result<FsId> {
        let prefix = Path::parse(prefix)?.name;

        if self
            .registrations
            .values()
            .any(|entry| entry.prefix == prefix)
        {
            return Err(VfsError::PrefixAlreadyRegistered);
        }

        if fs.metadata(fs.root())?.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory.into());
        }

        let next = self
            .next_id
            .checked_add(1)
            .ok_or(VfsError::IdentifierExhausted)?;

        let id = FsId(self.next_id);
        self.registrations.insert(id, Registration { prefix, fs });
        self.next_id = next;

        Ok(id)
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

        self.registrations
            .remove(&id)
            .map(|_| ())
            .ok_or(VfsError::UnknownFileSystem)
    }

    /// Finds the FS and node for the given normalized path.
    fn resolve(&self, path: &Path) -> Result<(FsId, &dyn FileSystem, NodeId)> {
        let path = path.name.as_str();
        // pick the longest prefix that matches the path, or / if none match
        let (id, entry) = self
            .registrations
            .iter()
            .filter(|(_, entry)| {
                entry.prefix == "/"
                    || path == entry.prefix
                    || path
                        .strip_prefix(entry.prefix.as_str())
                        .is_some_and(|tail| tail.starts_with('/'))
            })
            .max_by_key(|(_, entry)| entry.prefix.len())
            .ok_or(FsError::NotFound)?;

        let mut node = entry.fs.root();
        let tail = if entry.prefix == "/" {
            path
        } else {
            &path[entry.prefix.len()..]
        };

        for component in tail.split('/').filter(|part| !part.is_empty()) {
            if entry.fs.metadata(node)?.kind != NodeKind::Directory {
                return Err(FsError::NotDirectory.into());
            }
            node = entry.fs.lookup(node, component)?;
        }
        Ok((*id, entry.fs.as_ref(), node))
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

        if metadata.kind != NodeKind::File {
            return Err(FsError::IsDirectory.into());
        }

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
