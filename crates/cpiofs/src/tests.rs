use super::*;
use alloc::{format, string::ToString};
use vfs_core::MetadataUpdate;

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

#[test]
fn archive_error_display_and_error_trait() {
    let parse_err = cpio_read::read_archive(b"bad").unwrap_err();
    let cases = [
        (ArchiveError::Parse(parse_err), parse_err.to_string()),
        (
            ArchiveError::InvalidPath("bad/..".into()),
            String::from("invalid archive path \"bad/..\""),
        ),
        (
            ArchiveError::InvalidEntry("dir".into()),
            String::from("invalid archive entry \"dir\""),
        ),
        (
            ArchiveError::UnsupportedEntryType("fifo".into()),
            String::from("unsupported entry type for \"fifo\""),
        ),
        (
            ArchiveError::UnsupportedHardLinks("hl".into()),
            String::from("hard links are unsupported for \"hl\""),
        ),
        (
            ArchiveError::DuplicatePath("dup".into()),
            String::from("duplicate archive path \"dup\""),
        ),
        (
            ArchiveError::PathConflict("a/b".into()),
            String::from("file and directory conflict at \"a/b\""),
        ),
        (
            ArchiveError::IdentifierExhausted,
            String::from("node identifiers exhausted"),
        ),
    ];

    for (err, expected) in cases {
        assert_eq!(err.to_string(), expected);
        let dyn_err: &dyn core::error::Error = &err;
        assert_eq!(dyn_err.to_string(), expected);
    }
}

#[test]
fn node_implicit_directory_and_children_check() {
    let dir = Node::implicit_directory();
    assert_eq!(dir.metadata(), Metadata::new(NodeKind::Directory));
    assert!(dir.children().unwrap().is_empty());

    let file = Node {
        metadata: Some(Metadata::new(NodeKind::File)),
        data: NodeData::File(0..0),
    };
    assert_eq!(file.children(), Err(FsError::NotDirectory));
}

#[test]
fn lookup_validates_names_parents_and_missing_entries() {
    let fs = CpioFs::from_bytes(make_archive(&[("dir/file.txt", FILE, 1, b"ok")])).unwrap();
    let root = fs.root();
    assert_eq!(root, ROOT);

    let dir = fs.lookup(root, "dir").unwrap();
    let file = fs.lookup(dir, "file.txt").unwrap();

    for invalid in ["", ".", "..", "/", "a/b", "a\0b"] {
        assert_eq!(fs.lookup(root, invalid), Err(FsError::InvalidName));
    }

    assert_eq!(fs.lookup(NodeId::new(999), "dir"), Err(FsError::NotFound));
    assert_eq!(fs.lookup(file, "child"), Err(FsError::NotDirectory));
    assert_eq!(fs.lookup(root, "missing"), Err(FsError::NotFound));
    assert_eq!(fs.lookup(dir, "missing"), Err(FsError::NotFound));
}

#[test]
fn missing_nodes_and_unsupported_mutating_operations() {
    let mut fs = CpioFs::from_bytes(make_archive(&[("file", FILE, 1, b"data")])).unwrap();
    let root = fs.root();
    let file = fs.lookup(root, "file").unwrap();
    let missing = NodeId::new(999);

    assert_eq!(fs.metadata(missing), Err(FsError::NotFound));
    assert_eq!(fs.read_dir(missing), Err(FsError::NotFound));
    assert_eq!(fs.read(missing, 0, &mut [0; 4]), Err(FsError::NotFound));

    assert_eq!(
        fs.set_metadata(file, MetadataUpdate::default()),
        Err(FsError::Unsupported)
    );
    assert_eq!(
        fs.create(root, "new", NodeKind::File),
        Err(FsError::Unsupported)
    );
    assert_eq!(fs.write(file, 0, b"x"), Err(FsError::Unsupported));
    assert_eq!(fs.truncate(file, 1), Err(FsError::Unsupported));
    assert_eq!(fs.remove(root, "file"), Err(FsError::Unsupported));
}

#[test]
fn read_dir_returns_sorted_entries_and_read_handles_slices() {
    let fs = CpioFs::from_bytes(make_archive(&[
        ("z.txt", FILE, 1, b"hello"),
        ("sub/inner", FILE, 1, b"1"),
        ("a.txt", FILE, 1, b"a"),
        ("empty.bin", FILE, 1, b""),
        ("..hidden", FILE, 1, b"h"),
    ]))
    .unwrap();

    let entries = fs.read_dir(fs.root()).unwrap();
    let summary: Vec<(&str, NodeKind)> = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.kind))
        .collect();
    assert_eq!(
        summary,
        [
            ("..hidden", NodeKind::File),
            ("a.txt", NodeKind::File),
            ("empty.bin", NodeKind::File),
            ("sub", NodeKind::Directory),
            ("z.txt", NodeKind::File),
        ]
    );

    for entry in &entries {
        assert_eq!(fs.lookup(fs.root(), &entry.name), Ok(entry.node));
        assert_eq!(fs.metadata(entry.node).unwrap().kind, entry.kind);
    }

    let z = fs.lookup(fs.root(), "z.txt").unwrap();
    let mut buf = [0xAA; 5];
    assert_eq!(fs.read(z, 2, &mut buf), Ok(3));
    assert_eq!(buf, [b'l', b'l', b'o', 0xAA, 0xAA]);

    let empty = fs.lookup(fs.root(), "empty.bin").unwrap();
    buf.fill(0xAA);
    assert_eq!(fs.read(empty, 0, &mut buf), Ok(0));
    assert_eq!(buf, [0xAA; 5]);
}

#[test]
fn directory_normalization_conflicts_and_special_modes() {
    let fs = CpioFs::from_bytes(make_archive(&[
        ("./sub//.", DIR, 3, b""),
        ("zero_nlink", FILE, 0, b"ok"),
    ]))
    .unwrap();
    let sub = fs.lookup(fs.root(), "sub").unwrap();
    assert_eq!(fs.metadata(sub).unwrap().nlink, 3);
    let zero = fs.lookup(fs.root(), "zero_nlink").unwrap();
    assert_eq!(fs.metadata(zero).unwrap().nlink, 0);

    assert_eq!(
        CpioFs::from_bytes(make_archive(&[(".", DIR, 2, b""), ("./", DIR, 2, b"")])).err(),
        Some(ArchiveError::DuplicatePath("./".into()))
    );
    assert_eq!(
        CpioFs::from_bytes(make_archive(&[
            ("sub", DIR, 2, b""),
            ("./sub/.", DIR, 2, b"")
        ]))
        .err(),
        Some(ArchiveError::DuplicatePath("./sub/.".into()))
    );

    assert_eq!(
        CpioFs::from_bytes(make_archive(&[("a", DIR, 2, b""), ("a", FILE, 1, b"")])).err(),
        Some(ArchiveError::PathConflict("a".into()))
    );
    assert_eq!(
        CpioFs::from_bytes(make_archive(&[("a", FILE, 1, b""), ("a", DIR, 2, b"")])).err(),
        Some(ArchiveError::PathConflict("a".into()))
    );
    assert_eq!(
        CpioFs::from_bytes(make_archive(&[
            ("a", FILE, 1, b""),
            ("a/b/c", FILE, 1, b"")
        ]))
        .err(),
        Some(ArchiveError::PathConflict("a/b/c".into()))
    );

    for mode in [0o010644, 0o020644, 0o060644, 0o140755] {
        assert_eq!(
            CpioFs::from_bytes(make_archive(&[("special", mode, 1, b"")])).err(),
            Some(ArchiveError::UnsupportedEntryType("special".into()))
        );
    }

    for bad_dir in ["..", "a/../b"] {
        assert_eq!(
            CpioFs::from_bytes(make_archive(&[(bad_dir, DIR, 2, b"")])).err(),
            Some(ArchiveError::InvalidPath(bad_dir.into()))
        );
    }
}
