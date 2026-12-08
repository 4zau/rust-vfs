use super::*;
use alloc::{boxed::Box, rc::Rc, string::ToString, vec, vec::Vec};
use core::cell::Cell;

struct MockFs {
    root_kind: NodeKind,
    fail_root_metadata: Option<FsError>,
    set_metadata_called: Rc<Cell<bool>>,
    read_result: Rc<Cell<Option<core::result::Result<usize, FsError>>>>,
}

impl MockFs {
    fn new() -> Self {
        Self {
            root_kind: NodeKind::Directory,
            fail_root_metadata: None,
            set_metadata_called: Rc::new(Cell::new(false)),
            read_result: Rc::new(Cell::new(None)),
        }
    }
}

impl FileSystem for MockFs {
    fn root(&self) -> NodeId {
        NodeId::new(0)
    }

    fn lookup(&self, parent: NodeId, name: &str) -> core::result::Result<NodeId, FsError> {
        if parent == NodeId::new(0) {
            match name {
                "file" => Ok(NodeId::new(1)),
                "dir" => Ok(NodeId::new(2)),
                _ => Err(FsError::NotFound),
            }
        } else if parent == NodeId::new(2) {
            match name {
                "nested" => Ok(NodeId::new(1)),
                _ => Err(FsError::NotFound),
            }
        } else {
            Err(FsError::NotDirectory)
        }
    }

    fn metadata(&self, node: NodeId) -> core::result::Result<Metadata, FsError> {
        if node == NodeId::new(0) {
            if let Some(err) = self.fail_root_metadata {
                return Err(err);
            }
            Ok(Metadata::new(self.root_kind))
        } else if node == NodeId::new(1) {
            Ok(Metadata {
                size: 10,
                ..Metadata::new(NodeKind::File)
            })
        } else if node == NodeId::new(2) {
            Ok(Metadata::new(NodeKind::Directory))
        } else {
            Err(FsError::NotFound)
        }
    }

    fn set_metadata(
        &mut self,
        _node: NodeId,
        _update: MetadataUpdate,
    ) -> core::result::Result<(), FsError> {
        self.set_metadata_called.set(true);
        Err(FsError::Unsupported)
    }

    fn read_dir(&self, directory: NodeId) -> core::result::Result<Vec<DirEntry>, FsError> {
        if directory == NodeId::new(0) {
            Ok(vec![DirEntry {
                name: String::from("file"),
                node: NodeId::new(1),
                kind: NodeKind::File,
            }])
        } else if directory == NodeId::new(2) {
            Ok(Vec::new())
        } else if directory == NodeId::new(1) {
            Err(FsError::NotDirectory)
        } else {
            Err(FsError::NotFound)
        }
    }

    fn read(
        &self,
        file: NodeId,
        offset: usize,
        buffer: &mut [u8],
    ) -> core::result::Result<usize, FsError> {
        if file != NodeId::new(1) {
            return Err(FsError::IsDirectory);
        }
        if let Some(res) = self.read_result.get() {
            return res;
        }
        let data = b"0123456789";
        let count = buffer.len().min(data.len().saturating_sub(offset));
        if count != 0 {
            buffer[..count].copy_from_slice(&data[offset..offset + count]);
        }
        Ok(count)
    }
}

#[test]
fn vfs_error_display_and_from_fs_error() {
    let cases = [
        (VfsError::InvalidPath, "invalid absolute path"),
        (
            VfsError::PrefixAlreadyRegistered,
            "prefix already registered",
        ),
        (VfsError::UnknownFileSystem, "unknown filesystem"),
        (VfsError::IdentifierExhausted, "VFS handles exhausted"),
        (VfsError::InvalidDescriptor, "invalid file descriptor"),
        (VfsError::Busy, "filesystem has open files"),
        (
            VfsError::InvalidBackendResult,
            "filesystem returned an invalid byte count",
        ),
        (VfsError::Fs(FsError::NotFound), "entry not found"),
    ];

    for (err, expected) in cases {
        assert_eq!(err.to_string(), expected);
        let dyn_err: &dyn core::error::Error = &err;
        assert_eq!(dyn_err.to_string(), expected);
    }

    let converted: VfsError = FsError::Unsupported.into();
    assert_eq!(converted, VfsError::Fs(FsError::Unsupported));
}

#[test]
fn path_parse_normalizes_and_validates_paths() {
    for invalid in [
        "", "relative", "a/b", "/\0", "/a\0b", "/..", "/a/../b", "/a/..",
    ] {
        assert_eq!(Path::parse(invalid).err(), Some(VfsError::InvalidPath));
    }

    for (input, expected_name, expected_dir) in [
        ("/", "/", true),
        ("///", "/", true),
        ("/.", "/", true),
        ("/./.", "/", true),
        ("/a", "/a", false),
        ("/a/", "/a", true),
        ("/a/.", "/a", true),
        ("/a/./", "/a", true),
        ("//a//./b", "/a/b", false),
        ("/..file", "/..file", false),
        ("/a/.hidden", "/a/.hidden", false),
        ("/a/..b/.", "/a/..b", true),
    ] {
        let parsed = Path::parse(input).unwrap();
        assert_eq!(parsed.name, expected_name, "input: {input}");
        assert_eq!(parsed.directory, expected_dir, "input: {input}");
    }
}

#[test]
fn register_rejects_bad_roots_duplicates_and_exhausted_ids() {
    let mut vfs = Vfs::new();

    let mut file_root = MockFs::new();
    file_root.root_kind = NodeKind::File;
    assert_eq!(
        vfs.register("/bad", Box::new(file_root)),
        Err(VfsError::Fs(FsError::NotDirectory))
    );

    let mut failing_root = MockFs::new();
    failing_root.fail_root_metadata = Some(FsError::Unsupported);
    assert_eq!(
        vfs.register("/err", Box::new(failing_root)),
        Err(VfsError::Fs(FsError::Unsupported))
    );

    let id = vfs.register("/data", Box::new(MockFs::new())).unwrap();
    assert_eq!(id, FsId(0));
    assert_eq!(
        vfs.register("//data/./", Box::new(MockFs::new())),
        Err(VfsError::PrefixAlreadyRegistered)
    );

    vfs.next_id = u64::MAX;
    assert_eq!(
        vfs.register("/overflow", Box::new(MockFs::new())),
        Err(VfsError::IdentifierExhausted)
    );
    assert_eq!(vfs.registered_prefixes().count(), 1);
}

#[test]
fn resolve_checks_component_boundaries_and_intermediate_files() {
    let mut vfs = Vfs::new();
    vfs.register("/data", Box::new(MockFs::new())).unwrap();

    assert_eq!(
        vfs.metadata("/database/file"),
        Err(VfsError::Fs(FsError::NotFound))
    );

    assert_eq!(
        vfs.metadata("/data/file/nested"),
        Err(VfsError::Fs(FsError::NotDirectory))
    );

    assert_eq!(
        vfs.read_dir("/data/file"),
        Err(VfsError::Fs(FsError::NotDirectory))
    );
    assert_eq!(vfs.read_dir("/data").unwrap()[0].name, "file");
}

#[test]
fn set_metadata_validates_directory_suffix_before_calling_backend() {
    let mock = MockFs::new();
    let called = mock.set_metadata_called.clone();

    let mut vfs = Vfs::new();
    vfs.register("/", Box::new(mock)).unwrap();

    assert_eq!(
        vfs.set_metadata("/file/", MetadataUpdate::default()),
        Err(VfsError::Fs(FsError::NotDirectory))
    );
    assert!(!called.get());

    assert_eq!(
        vfs.set_metadata("/file", MetadataUpdate::default()),
        Err(VfsError::Fs(FsError::Unsupported))
    );
    assert!(called.get());
}

#[test]
fn open_rejects_exhausted_fds_and_bad_descriptors() {
    let mut vfs = Vfs::new();
    vfs.register("/", Box::new(MockFs::new())).unwrap();

    vfs.next_fd = u64::MAX;
    assert_eq!(vfs.open("/file"), Err(VfsError::IdentifierExhausted));
    assert!(vfs.open_files.is_empty());

    let invalid = FileDescriptor(123);
    let mut buf = [0u8; 4];
    assert_eq!(
        vfs.read(invalid, &mut buf),
        Err(VfsError::InvalidDescriptor)
    );
    assert_eq!(vfs.close(invalid), Err(VfsError::InvalidDescriptor));
}

#[test]
fn read_preserves_offset_on_backend_errors_and_overflow() {
    let mock = MockFs::new();
    let read_override = mock.read_result.clone();

    let mut vfs = Vfs::new();
    vfs.register("/", Box::new(mock)).unwrap();
    let fd = vfs.open("/file").unwrap();

    let mut buf = [0u8; 4];
    assert_eq!(vfs.read(fd, &mut buf[..2]), Ok(2));
    assert_eq!(&buf[..2], b"01");

    read_override.set(Some(Ok(5)));
    assert_eq!(vfs.read(fd, &mut buf), Err(VfsError::InvalidBackendResult));

    read_override.set(Some(Err(FsError::Unsupported)));
    assert_eq!(
        vfs.read(fd, &mut buf),
        Err(VfsError::Fs(FsError::Unsupported))
    );

    read_override.set(None);
    assert_eq!(vfs.read(fd, &mut buf[..2]), Ok(2));
    assert_eq!(&buf[..2], b"23");

    vfs.open_files.get_mut(&fd).unwrap().offset = usize::MAX - 1;
    read_override.set(Some(Ok(2)));
    assert_eq!(
        vfs.read(fd, &mut buf),
        Err(VfsError::Fs(FsError::SizeOverflow))
    );
    assert_eq!(vfs.open_files.get(&fd).unwrap().offset, usize::MAX - 1);

    read_override.set(Some(Ok(1)));
    assert_eq!(vfs.read(fd, &mut buf), Ok(1));
    assert_eq!(vfs.open_files.get(&fd).unwrap().offset, usize::MAX);
}

#[test]
fn unregister_rejects_unknown_and_busy_filesystems() {
    let mut vfs = Vfs::new();
    assert_eq!(vfs.unregister(FsId(0)), Err(VfsError::UnknownFileSystem));

    let id = vfs.register("/", Box::new(MockFs::new())).unwrap();
    let fd = vfs.open("/file").unwrap();
    assert_eq!(vfs.unregister(id), Err(VfsError::Busy));

    vfs.close(fd).unwrap();
    vfs.unregister(id).unwrap();
    assert_eq!(vfs.unregister(id), Err(VfsError::UnknownFileSystem));
}
