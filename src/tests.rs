use super::*;
use vfs_core::{DirEntry, FileSystem, FsError, Metadata, NodeId};

const FILE: u32 = 0o100644;
const DIR: u32 = 0o040755;

fn make_archive(entries: &[(&str, u32, u32, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (name, mode, nlink, data) in entries
        .iter()
        .copied()
        .chain([("TRAILER!!!", 0, 1, &[][..])])
    {
        bytes.extend_from_slice(b"070701");
        for field in [
            1,
            mode,
            1000,
            1001,
            nlink,
            123,
            data.len() as u32,
            0,
            0,
            0,
            0,
            (name.len() + 1) as u32,
            0,
        ] {
            bytes.extend_from_slice(format!("{field:08x}").as_bytes());
        }
        bytes.extend_from_slice(name.as_bytes());
        bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    bytes
}

struct FailingReadFs;

impl FileSystem for FailingReadFs {
    fn root(&self) -> NodeId {
        NodeId::new(0)
    }

    fn lookup(&self, parent: NodeId, name: &str) -> vfs_core::Result<NodeId> {
        if parent == NodeId::new(0) && name == "broken" {
            Ok(NodeId::new(1))
        } else {
            Err(FsError::NotFound)
        }
    }

    fn metadata(&self, node: NodeId) -> vfs_core::Result<Metadata> {
        match node {
            id if id == NodeId::new(0) => Ok(Metadata::new(NodeKind::Directory)),
            id if id == NodeId::new(1) => Ok(Metadata::new(NodeKind::File)),
            _ => Err(FsError::NotFound),
        }
    }

    fn read_dir(&self, directory: NodeId) -> vfs_core::Result<Vec<DirEntry>> {
        if directory == NodeId::new(0) {
            Ok(Vec::new())
        } else {
            Err(FsError::NotDirectory)
        }
    }

    fn read(&self, _file: NodeId, _offset: usize, _buffer: &mut [u8]) -> vfs_core::Result<usize> {
        Err(FsError::Unsupported)
    }
}

#[test]
fn to_vfs_path_resolves_relative_absolute_and_parent_components() {
    assert_eq!(to_vfs_path("/docs", "/readme.txt"), "/readme.txt");
    assert_eq!(to_vfs_path("/docs", "/"), "/");
    assert_eq!(to_vfs_path("/docs", "//a//./b"), "/a/b");
    assert_eq!(to_vfs_path("/docs", "/a//b/./../c"), "/a/c");

    assert_eq!(to_vfs_path("/", ""), "/");
    assert_eq!(to_vfs_path("/", "."), "/");
    assert_eq!(to_vfs_path("/", ".."), "/");
    assert_eq!(to_vfs_path("/", "docs"), "/docs");
    assert_eq!(to_vfs_path("/", "docs/"), "/docs/");
    assert_eq!(
        to_vfs_path("/", "../../docs/readme.txt"),
        "/docs/readme.txt"
    );

    assert_eq!(to_vfs_path("/docs/sub", ""), "/docs/sub");
    assert_eq!(to_vfs_path("/docs/sub", "file.txt"), "/docs/sub/file.txt");
    assert_eq!(to_vfs_path("/docs/sub", ".."), "/docs");
    assert_eq!(to_vfs_path("/docs/sub", "../"), "/docs/");
    assert_eq!(
        to_vfs_path("/docs/sub", "../other/file.txt"),
        "/docs/other/file.txt"
    );
    assert_eq!(to_vfs_path("/docs/sub", "../.."), "/");
    assert_eq!(to_vfs_path("/docs/sub", "../../.."), "/");
    assert_eq!(to_vfs_path("/docs/sub", "../../../a"), "/a");
    assert_eq!(to_vfs_path("/docs/sub", "file/./.."), "/docs/sub");

    assert_eq!(to_vfs_path("/docs", "."), "/docs/");
    assert_eq!(to_vfs_path("/docs", "./."), "/docs/");
    assert_eq!(to_vfs_path("/docs", "readme.txt/"), "/docs/readme.txt/");
    assert_eq!(to_vfs_path("/docs", "readme.txt/."), "/docs/readme.txt/");
    assert_eq!(to_vfs_path("/docs", "readme.txt/.//"), "/docs/readme.txt/");
    assert_eq!(to_vfs_path("/docs", ".hidden"), "/docs/.hidden");
    assert_eq!(to_vfs_path("/docs", "..file"), "/docs/..file");
}

#[test]
fn setup_vfs_mounts_valid_archive_and_rejects_invalid_bytes() {
    let bytes = make_archive(&[
        ("docs", DIR, 2, b""),
        ("docs/readme.txt", FILE, 1, b"hello vfs"),
    ]);

    let mut vfs = setup_vfs(bytes).unwrap();
    let prefixes: Vec<&str> = vfs.registered_prefixes().map(|(_, p)| p).collect();
    assert_eq!(prefixes, ["/"]);

    assert_eq!(vfs.metadata("/docs").unwrap().kind, NodeKind::Directory);
    assert_eq!(vfs.metadata("/docs/readme.txt").unwrap().size, 9);

    let fd = vfs.open("/docs/readme.txt").unwrap();
    let mut buf = [0u8; 16];
    let n = vfs.read(fd, &mut buf).unwrap();
    assert_eq!(&buf[..n], b"hello vfs");
    vfs.close(fd).unwrap();

    assert!(setup_vfs(Vec::new()).is_err());
    assert!(setup_vfs(b"not a cpio archive".to_vec()).is_err());

    let dup_bytes = make_archive(&[("a", FILE, 1, b"1"), ("a", FILE, 1, b"2")]);
    assert!(setup_vfs(dup_bytes).is_err());
}

#[test]
fn cat_stream_validates_targets_and_closes_fd_on_success_and_error() {
    let mut mem = MemFs::new();
    let root = mem.root();
    mem.create(root, "dir", NodeKind::Directory).unwrap();
    mem.create(root, "empty", NodeKind::File).unwrap();

    let mut vfs = Vfs::new();
    let mem_id = vfs.register("/", Box::new(mem)).unwrap();

    assert!(cat_stream(&mut vfs, "/missing").is_err());
    assert!(cat_stream(&mut vfs, "/dir").is_err());
    assert!(cat_stream(&mut vfs, "/empty/").is_err());

    cat_stream(&mut vfs, "/empty").unwrap();
    vfs.unregister(mem_id).unwrap();

    let fail_id = vfs.register("/fail", Box::new(FailingReadFs)).unwrap();
    let err = cat_stream(&mut vfs, "/fail/broken").unwrap_err();
    assert!(err.to_string().contains("operation is not supported"));
    vfs.unregister(fail_id).unwrap();
}
