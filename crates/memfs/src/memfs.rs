use super::*;

struct Node {
    data: NodeData,
    metadata: Metadata,
}

enum NodeData {
    File(Vec<u8>),
    Directory(BTreeMap<String, NodeId>),
    Symlink(String),
}

impl NodeData {
    fn kind(&self) -> NodeKind {
        match self {
            Self::File(_) => NodeKind::File,
            Self::Directory(_) => NodeKind::Directory,
            Self::Symlink(_) => NodeKind::Symlink,
        }
    }
}

pub struct MemFs {
    nodes: BTreeMap<NodeId, Node>,
    next_id: Option<u64>,
}

impl MemFs {
    /// Creates an empty filesystem whose root directory has ID zero.
    pub fn new() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            NodeId::new(0),
            Node {
                data: NodeData::Directory(BTreeMap::new()),
                metadata: Metadata::new(NodeKind::Directory),
            },
        );
        Self {
            nodes,
            next_id: Some(1),
        }
    }

    /// Updates selected stored attributes, including on the root directory.
    pub fn set_metadata(&mut self, node: NodeId, update: MetadataUpdate) -> Result<()> {
        const PERMISSION_BITS: u32 = 0o7777;

        let metadata = &mut self.nodes.get_mut(&node).ok_or(FsError::NotFound)?.metadata;
        if update
            .permissions
            .is_some_and(|bits| bits > PERMISSION_BITS)
        {
            return Err(FsError::InvalidMetadata);
        }

        if let Some(bits) = update.permissions {
            metadata.mode = (metadata.mode & !PERMISSION_BITS) | bits;
        }
        metadata.uid = update.uid.unwrap_or(metadata.uid);
        metadata.gid = update.gid.unwrap_or(metadata.gid);
        metadata.nlink = update.nlink.unwrap_or(metadata.nlink);
        metadata.mtime = update.mtime.unwrap_or(metadata.mtime);
        Ok(())
    }

    fn directory(&self, id: NodeId) -> Result<&BTreeMap<String, NodeId>> {
        match &self.nodes.get(&id).ok_or(FsError::NotFound)?.data {
            NodeData::Directory(entries) => Ok(entries),
            NodeData::File(_) | NodeData::Symlink(_) => Err(FsError::NotDirectory),
        }
    }

    fn file_mut(&mut self, id: NodeId) -> Result<&mut Vec<u8>> {
        match &mut self.nodes.get_mut(&id).ok_or(FsError::NotFound)?.data {
            NodeData::File(bytes) => Ok(bytes),
            NodeData::Directory(_) => Err(FsError::IsDirectory),
            NodeData::Symlink(_) => Err(FsError::Unsupported),
        }
    }
}

/// Rejects empty names, dots, and names containing path separators or NUL.
fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        Err(FsError::InvalidName)
    } else {
        Ok(())
    }
}

/// Ensures a byte vector can represent the requested length.
fn validate_size(size: usize) -> Result<()> {
    if size > isize::MAX as usize {
        Err(FsError::SizeOverflow)
    } else {
        Ok(())
    }
}

impl FileSystem for MemFs {
    /// Returns the root directory ID.
    fn root(&self) -> NodeId {
        NodeId::new(0)
    }

    /// Finds a named child in an existing directory.
    fn lookup(&self, parent: NodeId, name: &str) -> Result<NodeId> {
        validate_name(name)?;
        self.directory(parent)?
            .get(name)
            .copied()
            .ok_or(FsError::NotFound)
    }

    /// Returns stored attributes and current byte length.
    ///
    /// Directories have size zero.
    fn metadata(&self, node: NodeId) -> Result<Metadata> {
        let node = self.nodes.get(&node).ok_or(FsError::NotFound)?;
        Ok(Metadata {
            kind: node.data.kind(),
            size: match &node.data {
                NodeData::File(bytes) => bytes.len(),
                NodeData::Directory(_) => 0,
                NodeData::Symlink(target) => target.len(),
            },
            ..node.metadata
        })
    }

    fn set_metadata(&mut self, node: NodeId, update: MetadataUpdate) -> Result<()> {
        MemFs::set_metadata(self, node, update)
    }

    /// Lists children in name order.
    fn read_dir(&self, directory: NodeId) -> Result<Vec<DirEntry>> {
        self.directory(directory)?
            .iter()
            .map(|(name, &node)| {
                Ok(DirEntry {
                    name: name.clone(),
                    node,
                    kind: self.metadata(node)?.kind,
                })
            })
            .collect()
    }

    /// Creates an empty child with a fresh ID, rejecting duplicate names.
    fn create(&mut self, parent: NodeId, name: &str, kind: NodeKind) -> Result<NodeId> {
        validate_name(name)?;

        if self.directory(parent)?.contains_key(name) {
            return Err(FsError::AlreadyExists);
        }

        let value = self.next_id.ok_or(FsError::IdentifierExhausted)?;
        let id = NodeId::new(value);
        let node = match kind {
            NodeKind::File => NodeData::File(Vec::new()),
            NodeKind::Directory => NodeData::Directory(BTreeMap::new()),
            NodeKind::Symlink => return Err(FsError::Unsupported),
        };

        self.nodes.insert(
            id,
            Node {
                data: node,
                metadata: Metadata::new(kind),
            },
        );

        if let Some(Node {
            data: NodeData::Directory(entries),
            ..
        }) = self.nodes.get_mut(&parent)
        {
            entries.insert(String::from(name), id);
        }

        self.next_id = value.checked_add(1);
        Ok(id)
    }

    /// Copies available bytes into the buffer.
    ///
    /// Reading at or beyond EOF returns zero, including oversized offsets.
    fn read(&self, file: NodeId, offset: usize, buffer: &mut [u8]) -> Result<usize> {
        let bytes = match &self.nodes.get(&file).ok_or(FsError::NotFound)?.data {
            NodeData::File(bytes) => bytes,
            NodeData::Directory(_) => return Err(FsError::IsDirectory),
            NodeData::Symlink(_) => return Err(FsError::Unsupported),
        };

        let count = buffer.len().min(bytes.len().saturating_sub(offset));
        if count != 0 {
            buffer[..count].copy_from_slice(&bytes[offset..offset + count]);
        }

        Ok(count)
    }

    /// Writes bytes at an offset, extending with zeros when needed.
    fn write(&mut self, file: NodeId, offset: usize, data: &[u8]) -> Result<usize> {
        let bytes = self.file_mut(file)?;

        if data.is_empty() {
            return Ok(0);
        }

        let end = offset
            .checked_add(data.len())
            .ok_or(FsError::SizeOverflow)?;
        validate_size(end)?;

        if end > bytes.len() {
            bytes.resize(end, 0);
        }
        bytes[offset..end].copy_from_slice(data);
        Ok(data.len())
    }

    /// Resizes a file, discarding its tail or filling new bytes with zeros.
    fn truncate(&mut self, file: NodeId, length: usize) -> Result<()> {
        let bytes = self.file_mut(file)?;
        validate_size(length)?;
        bytes.resize(length, 0);
        Ok(())
    }

    /// Deletes a file or empty directory and invalidates its ID permanently.
    fn remove(&mut self, parent: NodeId, name: &str) -> Result<()> {
        let id = self.lookup(parent, name)?;
        if matches!(self.nodes.get(&id).ok_or(FsError::NotFound)?,
            Node { data: NodeData::Directory(entries), .. } if !entries.is_empty())
        {
            return Err(FsError::DirectoryNotEmpty);
        }
        if let Some(Node {
            data: NodeData::Directory(entries),
            ..
        }) = self.nodes.get_mut(&parent)
        {
            entries.remove(name);
        }
        self.nodes.remove(&id);
        Ok(())
    }

    fn read_link(&self, node: NodeId) -> Result<String> {
        match &self.nodes.get(&node).ok_or(FsError::NotFound)?.data {
            NodeData::Symlink(target) => Ok(target.clone()),
            _ => Err(FsError::NotSymlink),
        }
    }

    fn create_symlink(&mut self, parent: NodeId, name: &str, target: &str) -> Result<NodeId> {
        validate_name(name)?;
        if target.is_empty() || target.contains('\0') {
            return Err(FsError::InvalidPath);
        }
        if self.directory(parent)?.contains_key(name) {
            return Err(FsError::AlreadyExists);
        }

        let value = self.next_id.ok_or(FsError::IdentifierExhausted)?;
        let id = NodeId::new(value);
        self.nodes.insert(
            id,
            Node {
                data: NodeData::Symlink(String::from(target)),
                metadata: Metadata::new(NodeKind::Symlink),
            },
        );

        if let Some(Node {
            data: NodeData::Directory(entries),
            ..
        }) = self.nodes.get_mut(&parent)
        {
            entries.insert(String::from(name), id);
        }

        self.next_id = value.checked_add(1);
        Ok(id)
    }
}

impl Default for MemFs {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
