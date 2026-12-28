use std::io::Write;
use std::process::{Command, Output, Stdio};

const ARCHIVE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/sample.cpio");

fn run_shell(archive: Option<&str>, commands: &str) -> Output {
    let mut shell = Command::new(env!("CARGO_BIN_EXE_rust-vfs"))
        .arg("shell")
        .args(archive)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    shell
        .stdin
        .take()
        .unwrap()
        .write_all(commands.as_bytes())
        .unwrap();
    shell.wait_with_output().unwrap()
}

#[test]
fn shell_help_aligns_command_descriptions() {
    let output = run_shell(None, "help\nexit\n");
    assert!(output.status.success() && output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let rows = stdout
        .lines()
        .filter(|line| line.starts_with("  ") && line.contains(" - "))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 11, "{stdout}");
    assert!(
        rows[0].starts_with("  mount <архив.cpio> /точка"),
        "{stdout}"
    );
    let description_column = rows[0].split_once(" - ").unwrap().0.chars().count();
    for row in rows {
        assert_eq!(
            row.split_once(" - ").unwrap().0.chars().count(),
            description_column,
            "{row}",
        );
    }
}

#[test]
fn shell_lists_archive_at_root_and_normalizes_paths() {
    let output = run_shell(
        Some(ARCHIVE),
        "ls /\ncd //docs/./\npwd\ncat ../docs/readme.txt\ncd ..\npwd\nexit\n",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && stderr.is_empty(), "{stderr}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("[DIR]") && line.ends_with("  docs")),
        "{stdout}"
    );
    assert!(stdout.contains("vfs:/docs> /docs\n"), "{stdout}");
    assert!(stdout.contains("vfs:/> /\n"), "{stdout}");
    assert!(stdout.contains("Nested file\n"), "{stdout}");
}

#[test]
fn shell_mounts_and_unmounts_cpio_during_a_session() {
    let output = run_shell(
        None,
        concat!(
            "mount \"sample.cpio\" /first\n",
            "mount sample.cpio \"/second archive\"\n",
            "mounts\nls /\ncd /first/docs\n",
            "mount sample.cpio /first/docs/child\nls .\ncat child/docs/readme.txt\n",
            "unmount child/\ncat /first/docs/readme.txt\n",
            "unmount ../\npwd\ncat /second archive/docs/readme.txt\n",
            "unmount \"/second archive/\"\nmounts\nls /\nexit\n",
        ),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && stderr.is_empty(), "{stderr}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    for name in ["first", "second archive", "child"] {
        assert!(
            stdout
                .lines()
                .any(|line| line.contains("[DIR]") && line.ends_with(&format!("  {name}"))),
            "{stdout}"
        );
    }
    assert_eq!(stdout.matches("Nested file\n").count(), 3, "{stdout}");
    assert!(stdout.contains("vfs:/> /\n"), "{stdout}");
    let final_mounts = stdout.rsplit_once("Смонтированные префиксы:").unwrap().1;
    assert_eq!(final_mounts.matches("(ID:").count(), 1, "{stdout}");
    assert!(final_mounts.contains("(пустой каталог)"), "{stdout}");
}

#[test]
fn failed_mounts_and_unmounts_keep_existing_archives_accessible() {
    let output = run_shell(
        Some(ARCHIVE),
        concat!(
            "mount sample.cpio /cpio\n",
            "mount sample.cpio /cpio\n",
            "mount README.md /invalid\n",
            "cd /docs\nmount sample.cpio relative\n",
            "unmount /unknown\n",
            "unmount /\n",
            "cat /cpio/docs/readme.txt\n",
            "cat /docs/readme.txt\n",
            "mounts\n",
            "unmount /cpio\n",
            "cat /cpio/docs/readme.txt\n",
            "exit\n",
        ),
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    for error in [
        "mount: README.md -> /invalid:",
        "mount: sample.cpio -> relative: mount point must be an absolute VFS path",
        "prefix is not mounted",
        "cannot unmount the root filesystem",
    ] {
        assert!(stderr.contains(error), "{stderr}");
    }
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("Nested file\n").count(), 3, "{stdout}");
    assert_eq!(stdout.matches("(ID:").count(), 3, "{stdout}");
    assert_eq!(stdout.matches("ACTIVE").count(), 2, "{stdout}");
    assert_eq!(stdout.matches("SHADOWED").count(), 1, "{stdout}");
}

#[test]
fn shell_mounts_prefixes_independently_of_their_ancestors() {
    let output = run_shell(
        None,
        concat!(
            "mount sample.cpio /missing/child\n",
            "ls /missing\n",
            "cat /missing/child/docs/readme.txt\n",
            "mount sample.cpio /missing\n",
            "unmount /missing\n",
            "cat /missing/child/docs/readme.txt\n",
            "mounts\n",
            "unmount /missing/child\n",
            "cat /missing/child/docs/readme.txt\nexit\n",
        ),
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        stderr.lines().collect::<Vec<_>>(),
        [
            "ls: cannot access '/missing': entry not found",
            "cat: /missing/child/docs/readme.txt: entry not found",
        ],
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("Nested file\n").count(), 2, "{stdout}");
    assert!(stdout.contains("/missing/child (ID:"), "{stdout}");
}

#[test]
fn standalone_reads_archive_path_from_root() {
    let output = Command::new(env!("CARGO_BIN_EXE_rust-vfs"))
        .args([ARCHIVE, "/docs/readme.txt"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"Nested file\n");
}
