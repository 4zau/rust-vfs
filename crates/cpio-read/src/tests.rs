use super::*;
use alloc::{format, string::ToString, vec::Vec};

fn make_raw_member(fields: [u32; 13], name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"070701");
    for field in fields {
        out.extend_from_slice(format!("{field:08x}").as_bytes());
    }
    out.extend_from_slice(name);
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

fn make_member(name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut fields = [0u32; 13];
    fields[0] = 1;
    fields[1] = 0o100644;
    fields[4] = 1;
    fields[6] = data.len() as u32;
    fields[11] = name.len() as u32;
    make_raw_member(fields, name, data)
}

fn trailer() -> Vec<u8> {
    let mut fields = [0u32; 13];
    fields[4] = 1;
    fields[11] = b"TRAILER!!!\0".len() as u32;
    make_raw_member(fields, b"TRAILER!!!\0", b"")
}

#[test]
fn align4_rounds_up_and_detects_overflow() {
    assert_eq!(align4(0), Ok(0));
    assert_eq!(align4(1), Ok(4));
    assert_eq!(align4(2), Ok(4));
    assert_eq!(align4(3), Ok(4));
    assert_eq!(align4(4), Ok(4));
    assert_eq!(align4(5), Ok(8));
    assert_eq!(align4(usize::MAX - 4), Ok(usize::MAX - 3));
    assert_eq!(align4(usize::MAX - 3), Ok(usize::MAX - 3));
    assert_eq!(align4(usize::MAX - 2), Err(ErrorKind::SizeOverflow));
    assert_eq!(align4(usize::MAX - 1), Err(ErrorKind::SizeOverflow));
    assert_eq!(align4(usize::MAX), Err(ErrorKind::SizeOverflow));
}

#[test]
fn error_and_error_kind_display_messages() {
    let cases = [
        (ErrorKind::BadMagic, "expected CPIO newc magic 070701"),
        (ErrorKind::Truncated, "truncated CPIO entry"),
        (ErrorKind::InvalidEntry, "invalid CPIO entry"),
        (ErrorKind::SizeOverflow, "CPIO size exceeds supported range"),
        (ErrorKind::MissingTrailer, "missing CPIO trailer"),
        (ErrorKind::TrailingData, "nonzero data after CPIO trailer"),
    ];

    for (kind, text) in cases {
        assert_eq!(kind.to_string(), text);
        let err = Error { kind, offset: 42 };
        assert_eq!(err.to_string(), format!("{text} at byte 42"));
        let dyn_err: &dyn core::error::Error = &err;
        assert_eq!(dyn_err.to_string(), format!("{text} at byte 42"));
    }
}

#[test]
fn read_archive_handles_empty_input_and_empty_archive() {
    assert_eq!(
        read_archive(&[]),
        Err(Error {
            kind: ErrorKind::MissingTrailer,
            offset: 0,
        })
    );

    let mut only_trailer = trailer();
    assert_eq!(read_archive(&only_trailer), Ok(Vec::new()));

    only_trailer.extend_from_slice(&[0u8; 512]);
    assert_eq!(read_archive(&only_trailer), Ok(Vec::new()));
}

#[test]
fn read_archive_borrows_names_and_calculates_aligned_ranges() {
    let mut archive = Vec::new();
    archive.extend_from_slice(b"070701");
    let fields: [u32; 13] = [
        0xABCDEF01, // ino
        0o100644,   // mode
        0x000003E8, // uid
        0x000003E9, // gid
        1,          // nlink
        0x5F5E100,  // mtime
        3,          // size
        0xA,        // devmajor
        0xB,        // devminor
        0xC,        // rdevmajor
        0xD,        // rdevminor
        3,          // namesize ("ab\0")
        0,          // check
    ];
    for field in fields {
        archive.extend_from_slice(format!("{field:08X}").as_bytes());
    }
    archive.extend_from_slice(b"ab\0");
    archive.resize(116, 0);
    archive.extend_from_slice(b"xyz");
    archive.push(0);

    archive.extend_from_slice(&make_member(b"\0", b""));
    archive.extend_from_slice(&trailer());

    let entries = read_archive(&archive).unwrap();
    assert_eq!(entries.len(), 2);

    assert_eq!(entries[0].name, "ab");
    assert_eq!(entries[0].ino, 0xABCDEF01);
    assert_eq!(entries[0].data_range, 116..119);
    assert_eq!(&archive[entries[0].data_range.clone()], b"xyz");

    let start = archive.as_ptr() as usize;
    let end = start + archive.len();
    let name_ptr = entries[0].name.as_ptr() as usize;
    assert!(name_ptr >= start && name_ptr < end);

    assert_eq!(entries[1].name, "");
    assert_eq!(entries[1].data_range, 232..232);
}

#[test]
fn read_member_rejects_truncations_at_every_stage() {
    let member = make_member(b"ab\0", b"z");
    assert_eq!(member.len(), 120);

    assert_eq!(read_member(&[], 0), Err(ErrorKind::Truncated));
    assert_eq!(read_member(b"07070", 0), Err(ErrorKind::Truncated));

    for cut in [6, 109, 112, 114, 116, 118] {
        assert_eq!(
            read_member(&member[..cut], 0),
            Err(ErrorKind::Truncated),
            "expected Truncated at len {cut}"
        );
    }

    assert_eq!(
        read_archive(b"07070"),
        Err(Error {
            kind: ErrorKind::Truncated,
            offset: 0,
        })
    );
}

#[test]
fn read_member_rejects_bad_magic_and_malformed_headers() {
    let mut bad_magic = make_member(b"a\0", b"");
    bad_magic[5] = b'2';
    assert_eq!(read_member(&bad_magic, 0), Err(ErrorKind::BadMagic));

    for bad_byte in [b'g', b'G', b'+', b'-', b' ', 0x80] {
        let mut m = make_member(b"a\0", b"");
        m[6] = bad_byte;
        assert_eq!(read_member(&m, 0), Err(ErrorKind::InvalidEntry));
    }

    let zero_namesize = make_raw_member([0; 13], b"", b"");
    assert_eq!(read_member(&zero_namesize, 0), Err(ErrorKind::InvalidEntry));

    let no_nul = make_member(b"ab", b"");
    assert_eq!(read_member(&no_nul, 0), Err(ErrorKind::InvalidEntry));

    let embedded_nul = make_member(b"a\0b\0", b"");
    assert_eq!(read_member(&embedded_nul, 0), Err(ErrorKind::InvalidEntry));

    let bad_utf8 = make_member(b"\xff\0", b"");
    assert_eq!(read_member(&bad_utf8, 0), Err(ErrorKind::InvalidEntry));
}

#[test]
fn read_archive_reports_offset_of_subsequent_member_and_trailing_data() {
    let first = make_member(b"ok\0", b"12");
    let second_offset = first.len();

    let mut second_bad = first.clone();
    let mut corrupted = make_member(b"two\0", b"");
    corrupted[0] = b'X';
    second_bad.extend_from_slice(&corrupted);
    assert_eq!(
        read_archive(&second_bad),
        Err(Error {
            kind: ErrorKind::BadMagic,
            offset: second_offset,
        })
    );

    assert_eq!(
        read_archive(&first),
        Err(Error {
            kind: ErrorKind::MissingTrailer,
            offset: second_offset,
        })
    );

    let mut non_empty_trailer = first.clone();
    let mut fields = [0u32; 13];
    fields[6] = 1;
    fields[11] = b"TRAILER!!!\0".len() as u32;
    non_empty_trailer.extend_from_slice(&make_raw_member(fields, b"TRAILER!!!\0", b"x"));
    assert_eq!(
        read_archive(&non_empty_trailer),
        Err(Error {
            kind: ErrorKind::InvalidEntry,
            offset: second_offset,
        })
    );

    let mut with_trailing = first;
    with_trailing.extend_from_slice(&trailer());
    let expected_bad_offset = with_trailing.len() + 3;
    with_trailing.extend_from_slice(&[0, 0, 0, 0x42, 0]);
    assert_eq!(
        read_archive(&with_trailing),
        Err(Error {
            kind: ErrorKind::TrailingData,
            offset: expected_bad_offset,
        })
    );
}
