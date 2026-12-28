use super::*;
use alloc::{string::ToString, vec::Vec};

struct ReadOnlyStub;

impl FileSystem for ReadOnlyStub {
    fn root(&self) -> NodeId {
        NodeId::new(0)
    }

    fn lookup(&self, _parent: NodeId, _name: &str) -> Result<NodeId> {
        Err(FsError::NotFound)
    }

    fn metadata(&self, _node: NodeId) -> Result<Metadata> {
        Ok(Metadata::new(NodeKind::Directory))
    }

    fn read_dir(&self, _directory: NodeId) -> Result<Vec<DirEntry>> {
        Ok(Vec::new())
    }

    fn read(&self, _file: NodeId, _offset: usize, _buffer: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

#[test]
fn node_id_and_metadata_defaults_match_specification() {
    assert_eq!(NodeId::new(7), NodeId::new(7));
    assert!(NodeId::new(0) < NodeId::new(1));

    assert_eq!(
        Metadata::new(NodeKind::File),
        Metadata {
            kind: NodeKind::File,
            size: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            nlink: 1,
            mtime: 0,
        }
    );

    assert_eq!(
        Metadata::new(NodeKind::Directory),
        Metadata {
            kind: NodeKind::Directory,
            size: 0,
            mode: 0o040755,
            uid: 0,
            gid: 0,
            nlink: 1,
            mtime: 0,
        }
    );

    let update = MetadataUpdate::default();
    assert_eq!(update.permissions, None);
    assert_eq!(update.uid, None);
    assert_eq!(update.gid, None);
    assert_eq!(update.nlink, None);
    assert_eq!(update.mtime, None);
}

#[test]
fn fs_error_display_covers_all_variants() {
    let cases = [
        (FsError::NotFound, "entry not found"),
        (FsError::AlreadyExists, "entry already exists"),
        (FsError::InvalidName, "invalid entry name"),
        (FsError::InvalidPath, "invalid absolute path"),
        (FsError::InvalidMetadata, "invalid metadata attributes"),
        (FsError::NotDirectory, "node is not a directory"),
        (FsError::IsDirectory, "node is a directory"),
        (FsError::DirectoryNotEmpty, "directory is not empty"),
        (FsError::SizeOverflow, "file size exceeds supported range"),
        (FsError::IdentifierExhausted, "node identifiers exhausted"),
        (FsError::Unsupported, "operation is not supported"),
        (FsError::TooManySymlinks, "too many levels of symbolic links"),
        (FsError::NotSymlink, "node is not a symbolic link"),
    ];

    for (err, expected) in cases {
        assert_eq!(err.to_string(), expected);
        let dyn_err: &dyn core::error::Error = &err;
        assert_eq!(dyn_err.to_string(), expected);
    }
}

#[test]
fn filesystem_default_mutating_methods_return_unsupported() {
    let mut fs = ReadOnlyStub;
    let root = fs.root();

    assert_eq!(
        fs.set_metadata(root, MetadataUpdate::default()),
        Err(FsError::Unsupported)
    );
    assert_eq!(
        fs.create(root, "file", NodeKind::File),
        Err(FsError::Unsupported)
    );
    assert_eq!(fs.write(root, 0, b"data"), Err(FsError::Unsupported));
    assert_eq!(fs.truncate(root, 0), Err(FsError::Unsupported));
    assert_eq!(fs.remove(root, "file"), Err(FsError::Unsupported));
    assert_eq!(fs.read_link(root), Err(FsError::Unsupported));
    assert_eq!(fs.create_symlink(root, "link", "/target"), Err(FsError::Unsupported));
}
