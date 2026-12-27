use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use cpiofs::CpioFs;
use fuser::{
    FileAttr, FileType, Filesystem, MountOption, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry,
    ReplyOpen, Request,
};
use libc::{EIO, ENOENT, ENOSYS};
use memfs::MemFs;
use vfs_core::{FileSystem, Metadata, NodeKind, SeekFrom, Vfs, VfsError};

const TTL: Duration = Duration::from_secs(1);

// Linux inode <-> VFS path translation
struct InodeTable {
    ino_to_path: HashMap<u64, String>,
    path_to_ino: HashMap<String, u64>,
    next_ino: u64,
}

impl InodeTable {
    fn new() -> Self {
        let mut ino_to_path = HashMap::new();
        let mut path_to_ino = HashMap::new();
        // Root dir in fuse has inode = 1
        ino_to_path.insert(1, "/".to_string());
        path_to_ino.insert("/".to_string(), 1);
        Self {
            ino_to_path,
            path_to_ino,
            next_ino: 2,
        }
    }

    fn get_path(&self, ino: u64) -> Option<String> {
        self.ino_to_path.get(&ino).cloned()
    }

    fn get_or_insert(&mut self, path: &str) -> u64 {
        if let Some(&ino) = self.path_to_ino.get(path) {
            return ino;
        }
        let ino = self.next_ino;
        self.next_ino += 1;
        self.ino_to_path.insert(ino, path.to_string());
        self.path_to_ino.insert(path.to_string(), ino);
        ino
    }
}

struct VfsFuseAdapter {
    vfs: Mutex<Vfs>,
    inodes: Mutex<InodeTable>,
}

impl VfsFuseAdapter {
    fn new(vfs: Vfs) -> Self {
        Self {
            vfs: Mutex::new(vfs),
            inodes: Mutex::new(InodeTable::new()),
        }
    }

    // Convert 'vfs-core' metadata into 'FileAttr' structure for Linux kernel
    fn to_file_attr(ino: u64, meta: Metadata) -> FileAttr {
        let kind = match meta.kind {
            NodeKind::File => FileType::RegularFile,
            NodeKind::Directory => FileType::Directory,
            NodeKind::Symlink => FileType::Symlink,
        };
        let mtime = UNIX_EPOCH + Duration::from_secs(meta.mtime as u64);

        FileAttr {
            ino,
            size: meta.size as u64,
            blocks: (meta.size as u64).div_ceil(512),
            atime: mtime,
            mtime,
            ctime: mtime,
            crtime: mtime,
            kind,
            perm: (meta.mode & 0o7777) as u16,
            nlink: meta.nlink,
            uid: meta.uid,
            gid: meta.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn map_err(err: VfsError) -> i32 {
        match err {
            VfsError::Fs(vfs_core::FsError::NotFound) => ENOENT,
            VfsError::Fs(vfs_core::FsError::Unsupported) => ENOSYS,
            VfsError::Fs(vfs_core::FsError::TooManySymlinks) => libc::ELOOP,
            VfsError::Fs(vfs_core::FsError::NotSymlink) => libc::EINVAL,
            _ => EIO,
        }
    }

    fn join_vfs_path(parent: &str, name: &str) -> String {
        if parent == "/" {
            format!("/{name}")
        } else {
            format!("{parent}/{name}")
        }
    }
}

impl Filesystem for VfsFuseAdapter {
    fn lookup(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let Some(name_str) = name.to_str() else {
            reply.error(ENOENT);
            return;
        };

        let parent_path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(parent) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        let child_path = Self::join_vfs_path(&parent_path, name_str);
        let vfs = self.vfs.lock().unwrap();

        match vfs.symlink_metadata(&child_path) {
            Ok(meta) => {
                let ino = self.inodes.lock().unwrap().get_or_insert(&child_path);
                reply.entry(&TTL, &Self::to_file_attr(ino, meta), 0);
            }
            Err(e) => reply.error(Self::map_err(e)),
        }
    }

    fn getattr(&mut self, _req: &Request<'_>, ino: u64, reply: ReplyAttr) {
        let path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(ino) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        let vfs = self.vfs.lock().unwrap();
        match vfs.symlink_metadata(&path) {
            Ok(meta) => reply.attr(&TTL, &Self::to_file_attr(ino, meta)),
            Err(e) => reply.error(Self::map_err(e)),
        }
    }

    fn open(&mut self, _req: &Request<'_>, ino: u64, _flags: i32, reply: ReplyOpen) {
        let path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(ino) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        let mut vfs = self.vfs.lock().unwrap();
        match vfs.open(&path) {
            Ok(fd) => {
                // FUSE passes offset with every read
                let _ = vfs.close(fd);
                reply.opened(0, 0);
            }
            Err(e) => reply.error(Self::map_err(e)),
        }
    }

    fn read(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        size: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyData,
    ) {
        let path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(ino) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        let mut vfs = self.vfs.lock().unwrap();
        let fd = match vfs.open(&path) {
            Ok(fd) => fd,
            Err(e) => {
                reply.error(Self::map_err(e));
                return;
            }
        };

        if let Err(e) = vfs.lseek(fd, offset as isize, SeekFrom::Start) {
            let _ = vfs.close(fd);
            reply.error(Self::map_err(e));
            return;
        }

        let mut buf = vec![0u8; size as usize];
        let res = vfs.read(fd, &mut buf);
        let _ = vfs.close(fd);

        match res {
            Ok(n) => reply.data(&buf[..n]),
            Err(e) => reply.error(Self::map_err(e)),
        }
    }

    fn readdir(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        let dir_path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(ino) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        // Collect entries from the underlying FS and merge direct child mount prefixes (e.g. "/cpio")
        let merged_entries: BTreeMap<String, FileType> = {
            let vfs = self.vfs.lock().unwrap();
            let entries = match vfs.read_dir(&dir_path) {
                Ok(list) => list,
                Err(e) => {
                    reply.error(Self::map_err(e));
                    return;
                }
            };

            let mut map = BTreeMap::new();
            for entry in entries {
                let kind = match entry.kind {
                    NodeKind::File => FileType::RegularFile,
                    NodeKind::Directory => FileType::Directory,
                    NodeKind::Symlink => FileType::Symlink,
                };
                map.insert(entry.name, kind);
            }

            let parent = dir_path.trim_end_matches('/');
            for (_, prefix) in vfs.registered_prefixes() {
                if let Some(child_name) = prefix
                    .strip_prefix(parent)
                    .and_then(|rest| rest.strip_prefix('/'))
                {
                    if !child_name.is_empty() && !child_name.contains('/') {
                        map.entry(child_name.to_string())
                            .or_insert(FileType::Directory);
                    }
                }
            }

            map
        };

        // ".", ".." entries and merged directory content
        let mut full_list: Vec<(u64, FileType, String)> = vec![
            (ino, FileType::Directory, ".".to_string()),
            (1, FileType::Directory, "..".to_string()),
        ];

        {
            let mut inodes = self.inodes.lock().unwrap();
            for (name, kind) in merged_entries {
                let child_path = Self::join_vfs_path(&dir_path, &name);
                let child_ino = inodes.get_or_insert(&child_path);
                full_list.push((child_ino, kind, name));
            }
        }

        for (i, (entry_ino, kind, name)) in full_list.into_iter().enumerate().skip(offset as usize)
        {
            if reply.add(entry_ino, (i + 1) as i64, kind, name) {
                break;
            }
        }

        reply.ok();
    }

    fn readlink(&mut self, _req: &Request<'_>, ino: u64, reply: ReplyData) {
        let path = {
            let inodes = self.inodes.lock().unwrap();
            match inodes.get_path(ino) {
                Some(p) => p,
                None => {
                    reply.error(ENOENT);
                    return;
                }
            }
        };

        let vfs = self.vfs.lock().unwrap();
        match vfs.read_link(&path) {
            Ok(target) => reply.data(target.as_bytes()),
            Err(e) => reply.error(Self::map_err(e)),
        }
    }
}

fn is_valid_single_level_prefix(prefix: &str) -> bool {
    let Some(name) = prefix.strip_prefix('/') else {
        return false;
    };
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

fn setup_demo_vfs(
    archive_bytes: Vec<u8>,
    cpio_prefix: &str,
) -> Result<Vfs, Box<dyn std::error::Error>> {
    // 1. Create an in-memory FS at "/" with a sample file
    let mut memfs = MemFs::default();
    let root = memfs.root();
    let note = memfs.create(root, "memnote.txt", NodeKind::File)?;
    memfs.write(note, 0, b"Hello from MemFs!\n")?;

    // 2. Register MemFs at "/" and CpioFs at the requested prefix
    let mut vfs = Vfs::new();
    vfs.register("/", Box::new(memfs))?;
    vfs.register(cpio_prefix, Box::new(CpioFs::from_bytes(archive_bytes)?))?;

    Ok(vfs)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 || args.len() > 4 {
        eprintln!("Usage:   cargo run -p vfs-fuse -- <archive.cpio> <mount_point> [cpio_prefix]");
        eprintln!("Example: cargo run -p vfs-fuse -- sample.cpio /tmp/rustvfs /archive");
        process::exit(1);
    }

    let archive_path = &args[1];
    let mount_point = PathBuf::from(&args[2]);
    let cpio_prefix = args.get(3).map(String::as_str).unwrap_or("/cpio");

    if !is_valid_single_level_prefix(cpio_prefix) {
        eprintln!(
            "Error: cpio_prefix must be a single-level absolute path (e.g. '/cpio' or '/archive')."
        );
        process::exit(1);
    }

    if !mount_point.exists() {
        fs::create_dir_all(&mount_point)?;
    }

    let bytes = fs::read(archive_path)?;
    let vfs = setup_demo_vfs(bytes, cpio_prefix)?;

    println!(
        "Mounting MemFs at '/' and '{archive_path}' at '{cpio_prefix}' inside '{}'...",
        mount_point.display()
    );
    println!(
        "Press Ctrl+C and then run 'fusermount -u {}' to unmount.",
        mount_point.display()
    );
    let options = vec![MountOption::RO, MountOption::FSName("rust-vfs".to_string())];
    fuser::mount2(VfsFuseAdapter::new(vfs), &mount_point, &options)?;
    Ok(())
}
