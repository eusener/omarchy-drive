//! `Filesystem` sobre a fachada [`OnDemandPair`]. Metadados respondem na hora
//! a partir da visão; abrir (que pode baixar) responde depois, numa tarefa do
//! runtime tokio, para um download não congelar a montagem.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo, LockOwner,
    OpenAccMode, OpenFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty,
    ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, ReplyXattr, Request, TimeOrNow, WriteFlags,
};
use omarchy_drive_core::ondemand::pair::{FsError, OnDemandPair};
use omarchy_drive_core::ondemand::view::Node;
use tracing::{debug, warn};

use crate::TTL;

/// Atributo estendido, somente leitura, com a disponibilidade do item
/// (`cloud`, `offline`, `pinned`, `syncing`), para qualquer ferramenta ler.
pub const STATE_XATTR: &str = "user.omarchy-drive.state";

/// Processos que não podem disparar downloads (miniaturas e indexadores).
/// Os nomes são o `comm` do processo, truncado pelo kernel em 15 caracteres.
pub const DEFAULT_BACKGROUND_READERS: &[&str] = &[
    "gnome-thumbnail",
    "gdk-pixbuf-thum",
    // GNOME 49+: imagens via glycin; PDF via Papers; documentos de escritório via libgsf.
    "glycin-thumbnai",
    "papers-thumbnai",
    "gsf-office-thum",
    "ffmpegthumbnail",
    "totem-video-thu",
    "evince-thumbnai",
    "tumblerd",
    "localsearch-ext",
    "localsearch-3",
    "localsearch-wri",
    "tracker-extract",
    "tracker-miner-f",
    "baloo_file",
    "baloo_file_extr",
];

struct Handle {
    ino: u64,
    file: File,
    wrote: bool,
}

pub struct OnDemandFs {
    pair: Arc<OnDemandPair>,
    rt: tokio::runtime::Handle,
    uid: u32,
    gid: u32,
    background_readers: Arc<Vec<String>>,
    handles: Arc<Mutex<HashMap<u64, Handle>>>,
    next_fh: Arc<AtomicU64>,
}

fn errno(e: &FsError) -> Errno {
    match e {
        FsError::NotFound => Errno::ENOENT,
        FsError::Exists => Errno::EEXIST,
        FsError::NotEmpty => Errno::ENOTEMPTY,
        FsError::NotDir => Errno::ENOTDIR,
        FsError::IsDir => Errno::EISDIR,
        FsError::ReadOnly => Errno::EROFS,
        FsError::Denied => Errno::EACCES,
        FsError::InvalidName(_) => Errno::EINVAL,
        FsError::Unavailable(_) | FsError::Other(_) => Errno::EIO,
    }
}

fn io_errno(e: &std::io::Error) -> Errno {
    Errno::from_i32(e.raw_os_error().unwrap_or(libc::EIO))
}

/// Sem data do provedor (a raiz, por exemplo): o momento em que o processo
/// começou, em vez de 1970.
fn to_time(ms: i64) -> SystemTime {
    static START: std::sync::OnceLock<SystemTime> = std::sync::OnceLock::new();
    if ms <= 0 {
        *START.get_or_init(SystemTime::now)
    } else {
        UNIX_EPOCH + Duration::from_millis(ms as u64)
    }
}

/// Nome do processo (não da thread) que fez a requisição.
fn process_name(pid: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let tgid = status
        .lines()
        .find_map(|l| l.strip_prefix("Tgid:"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| pid.to_string());
    std::fs::read_to_string(format!("/proc/{tgid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

impl OnDemandFs {
    pub fn new(
        pair: Arc<OnDemandPair>,
        rt: tokio::runtime::Handle,
        background_readers: Vec<String>,
    ) -> Self {
        // SAFETY: getuid/getgid não têm pré-condições.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        Self {
            pair,
            rt,
            uid,
            gid,
            background_readers: Arc::new(background_readers),
            handles: Arc::new(Mutex::new(HashMap::new())),
            next_fh: Arc::new(AtomicU64::new(1)),
        }
    }

    fn attr(&self, n: &Node) -> FileAttr {
        attr_of(&self.pair, n, self.uid, self.gid)
    }

    fn is_background_reader(&self, pid: u32) -> bool {
        process_name(pid).is_some_and(|name| {
            self.background_readers
                .iter()
                .any(|r| name.starts_with(r.as_str()))
        })
    }
}

fn attr_of(pair: &OnDemandPair, n: &Node, uid: u32, gid: u32) -> FileAttr {
    let ro = pair.download_only;
    let (mut size, mut mtime, mut blocks) = (n.size, to_time(n.mtime_ms), 0);
    if !n.is_dir {
        // Conteúdo local (editado ou em cache): tamanho real do arquivo e os
        // blocos que ele ocupa no disco; fora do cache, zero blocos.
        let local = pair.state.lock().unwrap().cache_get(n.ino).ok().flatten();
        if let Some(e) = local
            && let Ok(md) = std::fs::metadata(pair.cache.path(n.ino))
        {
            if e.dirty {
                size = md.len();
                mtime = md.modified().unwrap_or(mtime);
            }
            blocks = md.len().div_ceil(512);
        }
    }
    FileAttr {
        ino: INodeNo(n.ino),
        size,
        blocks,
        atime: mtime,
        mtime,
        ctime: mtime,
        crtime: mtime,
        kind: if n.is_dir {
            FileType::Directory
        } else {
            FileType::RegularFile
        },
        perm: match (n.is_dir, ro || n.native) {
            (true, false) => 0o755,
            (true, true) => 0o555,
            (false, false) => 0o644,
            (false, true) => 0o444,
        },
        nlink: if n.is_dir { 2 } else { 1 },
        uid,
        gid,
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

impl Filesystem for OnDemandFs {
    fn init(&mut self, _req: &Request, config: &mut fuser::KernelConfig) -> std::io::Result<()> {
        // Com O_TRUNC no open, salvar por cima de um arquivo não baixa o
        // conteúdo antigo só para jogá-lo fora.
        if let Err(missing) = config.add_capabilities(fuser::InitFlags::FUSE_ATOMIC_O_TRUNC) {
            debug!("kernel sem {missing:?}");
        }
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::ENOENT);
        };
        match self.pair.lookup(parent.0, name) {
            Some(n) => reply.entry(&TTL, &self.attr(&n), Generation(0)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.pair.get(ino.0) {
            Some(n) => reply.attr(&TTL, &self.attr(&n)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(dir) = self.pair.get(ino.0) else {
            return reply.error(Errno::ENOENT);
        };
        if !dir.is_dir {
            return reply.error(Errno::ENOTDIR);
        }
        let mut entries: Vec<(u64, FileType, String)> = vec![
            (dir.ino, FileType::Directory, ".".into()),
            (dir.parent, FileType::Directory, "..".into()),
        ];
        entries.extend(self.pair.children(dir.ino).into_iter().map(|c| {
            let kind = if c.is_dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            };
            (c.ino, kind, c.name)
        }));
        for (i, (ino, kind, name)) in entries.into_iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(ino), (i + 1) as u64, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn open(
        &self,
        req: &Request,
        ino: INodeNo,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        let write = !matches!(flags.acc_mode(), OpenAccMode::O_RDONLY);
        let truncate = flags.0 & libc::O_TRUNC != 0;
        let allow_download = write || !self.is_background_reader(req.pid());
        let pair = self.pair.clone();
        let handles = self.handles.clone();
        let next = self.next_fh.clone();
        self.rt.spawn(async move {
            let path = if write {
                pair.open_write(ino.0, truncate).await
            } else {
                pair.open_read(ino.0, allow_download).await
            };
            let path: PathBuf = match path {
                Ok(p) => p,
                Err(e) => {
                    if !matches!(e, FsError::Denied) {
                        warn!(pair = %pair.name, ino = ino.0, "abertura falhou: {e}");
                    }
                    return reply.error(errno(&e));
                }
            };
            let file = File::options().read(true).write(write).open(&path);
            let mut file = match file {
                Ok(f) => f,
                Err(e) => return reply.error(io_errno(&e)),
            };
            let mut wrote = false;
            if write && truncate {
                if let Err(e) = pair.begin_write(ino.0) {
                    return reply.error(errno(&e));
                }
                if let Err(e) = file.set_len(0) {
                    return reply.error(io_errno(&e));
                }
                wrote = true;
            }
            let _ = &mut file;
            pair.cache.opened(ino.0);
            let fh = next.fetch_add(1, Ordering::Relaxed);
            handles.lock().unwrap().insert(
                fh,
                Handle {
                    ino: ino.0,
                    file,
                    wrote,
                },
            );
            reply.opened(FileHandle(fh), FopenFlags::empty());
        });
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let h = self.handles.lock().unwrap();
        let Some(h) = h.get(&fh.0) else {
            return reply.error(Errno::EBADF);
        };
        let mut buf = vec![0u8; size as usize];
        let mut got = 0;
        while got < buf.len() {
            match h.file.read_at(&mut buf[got..], offset + got as u64) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return reply.error(io_errno(&e)),
            }
        }
        reply.data(&buf[..got]);
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let mut hs = self.handles.lock().unwrap();
        let Some(h) = hs.get_mut(&fh.0) else {
            return reply.error(Errno::EBADF);
        };
        if !h.wrote {
            if let Err(e) = self.pair.begin_write(h.ino) {
                return reply.error(errno(&e));
            }
            h.wrote = true;
        }
        match h.file.write_all_at(data, offset) {
            Ok(()) => reply.written(data.len() as u32),
            Err(e) => reply.error(io_errno(&e)),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let (ino, wrote) = {
            let hs = self.handles.lock().unwrap();
            let Some(h) = hs.get(&fh.0) else {
                return reply.error(Errno::EBADF);
            };
            if let Err(e) = h.file.sync_data() {
                return reply.error(io_errno(&e));
            }
            (h.ino, h.wrote)
        };
        if wrote && let Err(e) = self.pair.content_changed(ino) {
            return reply.error(errno(&e));
        }
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        let h = self.handles.lock().unwrap().remove(&fh.0);
        if let Some(h) = h {
            self.pair.cache.closed(h.ino);
            if h.wrote
                && let Err(e) = self.pair.content_changed(h.ino)
            {
                warn!(pair = %self.pair.name, ino = h.ino, "registrando gravação: {e}");
                return reply.error(errno(&e));
            }
        }
        reply.ok();
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        reply: ReplyCreate,
    ) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::EINVAL);
        };
        let n = match self.pair.create(parent.0, name, false) {
            Ok(n) => n,
            Err(e) => return reply.error(errno(&e)),
        };
        let file = match File::options()
            .read(true)
            .write(true)
            .open(self.pair.cache.path(n.ino))
        {
            Ok(f) => f,
            Err(e) => return reply.error(io_errno(&e)),
        };
        self.pair.cache.opened(n.ino);
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.handles.lock().unwrap().insert(
            fh,
            Handle {
                ino: n.ino,
                file,
                wrote: true,
            },
        );
        reply.created(
            &TTL,
            &self.attr(&n),
            Generation(0),
            FileHandle(fh),
            FopenFlags::empty(),
        );
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::EINVAL);
        };
        match self.pair.create(parent.0, name, true) {
            Ok(n) => reply.entry(&TTL, &self.attr(&n), Generation(0)),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::ENOENT);
        };
        match self.pair.unlink(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::ENOENT);
        };
        match self.pair.rmdir(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: fuser::RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        if !flags.is_empty() {
            // RENAME_EXCHANGE / RENAME_NOREPLACE / WHITEOUT: não suportados.
            return reply.error(Errno::EINVAL);
        }
        let (Some(name), Some(newname)) = (name.to_str(), newname.to_str()) else {
            return reply.error(Errno::EINVAL);
        };
        match self.pair.rename(parent.0, name, newparent.0, newname) {
            Ok(_) => reply.ok(),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let Some(n) = self.pair.get(ino.0) else {
            return reply.error(Errno::ENOENT);
        };
        if size.is_none() && mtime.is_none() {
            // chmod/chown: aceitos sem efeito (permissões são fixas).
            return reply.attr(&TTL, &self.attr(&n));
        }
        if n.is_dir {
            return reply.attr(&TTL, &self.attr(&n));
        }
        let pair = self.pair.clone();
        let (uid, gid) = (self.uid, self.gid);
        self.rt.spawn(async move {
            let r: Result<(), FsError> = async {
                let path = pair.open_write(ino.0, size == Some(0)).await?;
                pair.begin_write(ino.0)?;
                let f = File::options()
                    .write(true)
                    .open(&path)
                    .map_err(|e| FsError::Other(e.into()))?;
                if let Some(s) = size {
                    f.set_len(s).map_err(|e| FsError::Other(e.into()))?;
                }
                if let Some(t) = mtime {
                    let t = match t {
                        TimeOrNow::SpecificTime(t) => t,
                        TimeOrNow::Now => SystemTime::now(),
                    };
                    f.set_modified(t).map_err(|e| FsError::Other(e.into()))?;
                }
                pair.content_changed(ino.0)?;
                Ok(())
            }
            .await;
            match r {
                Ok(()) => match pair.get(ino.0) {
                    Some(n) => reply.attr(&TTL, &attr_of(&pair, &n, uid, gid)),
                    None => reply.error(Errno::ENOENT),
                },
                Err(e) => {
                    debug!(pair = %pair.name, ino = ino.0, "setattr falhou: {e}");
                    reply.error(errno(&e))
                }
            }
        });
    }

    fn getxattr(&self, _req: &Request, ino: INodeNo, name: &OsStr, size: u32, reply: ReplyXattr) {
        if name != STATE_XATTR {
            return reply.error(Errno::ENODATA);
        }
        let state = match self.pair.availability(ino.0) {
            Ok(Some(s)) => s,
            Ok(None) => return reply.error(Errno::ENOENT),
            Err(e) => {
                debug!(pair = %self.pair.name, "estado de {}: {e:#}", ino.0);
                return reply.error(Errno::EIO);
            }
        };
        let v = state.as_str().as_bytes();
        if size == 0 {
            reply.size(v.len() as u32);
        } else if (size as usize) < v.len() {
            reply.error(Errno::ERANGE);
        } else {
            reply.data(v);
        }
    }

    fn listxattr(&self, _req: &Request, ino: INodeNo, size: u32, reply: ReplyXattr) {
        if self.pair.get(ino.0).is_none() {
            return reply.error(Errno::ENOENT);
        }
        // Lista de nomes terminados em NUL.
        let mut v = STATE_XATTR.as_bytes().to_vec();
        v.push(0);
        if size == 0 {
            reply.size(v.len() as u32);
        } else if (size as usize) < v.len() {
            reply.error(Errno::ERANGE);
        } else {
            reply.data(&v);
        }
    }

    fn setxattr(
        &self,
        _req: &Request,
        _ino: INodeNo,
        name: &OsStr,
        _value: &[u8],
        _flags: i32,
        _position: u32,
        reply: ReplyEmpty,
    ) {
        reply.error(if name == STATE_XATTR {
            Errno::EPERM
        } else {
            Errno::ENOTSUP
        });
    }

    fn removexattr(&self, _req: &Request, _ino: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        reply.error(if name == STATE_XATTR {
            Errno::EPERM
        } else {
            Errno::ENOTSUP
        });
    }

    // Chamadas opcionais: "não suportado" em silêncio (o padrão da fuser
    // registra um aviso a cada chamada). O kernel recorre a getattr, a cópias
    // comuns e ao lseek genérico.
    fn statx(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: Option<FileHandle>,
        _flags: u32,
        _mask: fuser::StatxMask,
        reply: fuser::ReplyStatx,
    ) {
        reply.error(Errno::ENOSYS);
    }

    fn ioctl(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _flags: fuser::IoctlFlags,
        _cmd: u32,
        _in_data: &[u8],
        _out_size: u32,
        reply: fuser::ReplyIoctl,
    ) {
        reply.error(Errno::ENOTTY);
    }

    fn lseek(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _offset: i64,
        _whence: i32,
        reply: fuser::ReplyLseek,
    ) {
        reply.error(Errno::ENOSYS);
    }

    fn copy_file_range(
        &self,
        _req: &Request,
        _ino_in: INodeNo,
        _fh_in: FileHandle,
        _offset_in: u64,
        _ino_out: INodeNo,
        _fh_out: FileHandle,
        _offset_out: u64,
        _len: u64,
        _flags: fuser::CopyFileRangeFlags,
        reply: ReplyWrite,
    ) {
        reply.error(Errno::ENOSYS);
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        const BS: u64 = 4096;
        let q = self.pair.quota.lock().unwrap().clone();
        let (total, used) = match q {
            Some(q) => (q.total.unwrap_or(q.used.max(1) * 2), q.used),
            None => (1 << 40, 0),
        };
        let blocks = total / BS;
        let free = total.saturating_sub(used) / BS;
        reply.statfs(
            blocks,
            free,
            free,
            1 << 20,
            1 << 20,
            BS as u32,
            255,
            BS as u32,
        );
    }
}
