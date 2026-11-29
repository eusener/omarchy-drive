//! Sistema de arquivos FUSE dos pares sob demanda.
//!
//! A montagem usa a crate `fuser` (via `fusermount3`, sem root). As consultas
//! de metadados respondem na hora a partir da visão em memória; o que depende
//! de rede ou de disco lento responde depois, numa tarefa do runtime tokio.

pub mod fs;

pub use fuser;

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result};
use fuser::{
    Config, Errno, FileAttr, FileHandle, FileType, Filesystem, INodeNo, MountOption, ReplyAttr,
    ReplyDirectory, ReplyEntry, Request,
};

/// Tempo que o kernel pode guardar atributos e nomes sem perguntar de novo.
pub const TTL: Duration = Duration::from_secs(1);

/// O `/dev/fuse` está acessível e o `fusermount3` existe? (Os testes que
/// montam de verdade são pulados quando não está.)
pub fn fuse_available() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
        .is_ok()
        && std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("fusermount3").exists()))
}

/// Opções de montagem comuns: nome no `mount`, permissões do kernel, sem atime.
pub fn mount_config(pair: &str, read_only: bool) -> Config {
    let mut c = Config::default();
    c.mount_options = vec![
        MountOption::FSName(format!("omarchy-drive:{pair}")),
        // O GIO decide se uma montagem é remota pelo tipo, numa lista fixa
        // (sem tipo genérico para FUSE de nuvem). Como `fuse.sshfs`, o Nautilus
        // com miniaturas "só locais" e o localsearch deixam a pasta em paz em vez
        // de baixar tudo para gerar miniaturas e índices.
        MountOption::Subtype("sshfs".into()),
        MountOption::DefaultPermissions,
        MountOption::NoAtime,
        MountOption::NoDev,
        MountOption::NoSuid,
        if read_only {
            MountOption::RO
        } else {
            MountOption::RW
        },
    ];
    c
}

/// Montagem ativa: desmonta ao ser descartada.
pub struct Mounted {
    session: Option<fuser::BackgroundSession>,
}

impl Mounted {
    pub fn notifier(&self) -> Option<fuser::Notifier> {
        self.session.as_ref().map(|s| s.notifier())
    }

    /// Desmonta e espera a sessão terminar.
    pub fn unmount(mut self) -> Result<()> {
        if let Some(s) = self.session.take() {
            s.umount_and_join().context("desmontando")?;
        }
        Ok(())
    }
}

/// Monta `fs` em `mountpoint`, numa thread própria.
pub fn mount<FS: Filesystem + Send + 'static>(
    fs: FS,
    mountpoint: &Path,
    config: &Config,
) -> Result<Mounted> {
    let session = fuser::spawn_mount(fs, mountpoint, config)
        .with_context(|| format!("montando {}", mountpoint.display()))?;
    Ok(Mounted {
        session: Some(session),
    })
}

/// Sistema de arquivos vazio (só a raiz): esqueleto usado para conferir a
/// montagem.
pub struct EmptyFs {
    pub uid: u32,
    pub gid: u32,
}

impl EmptyFs {
    fn root_attr(&self) -> FileAttr {
        FileAttr {
            ino: INodeNo::ROOT,
            size: 0,
            blocks: 0,
            atime: UNIX_EPOCH,
            mtime: UNIX_EPOCH,
            ctime: UNIX_EPOCH,
            crtime: UNIX_EPOCH,
            kind: FileType::Directory,
            perm: 0o755,
            nlink: 2,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }
}

impl Filesystem for EmptyFs {
    fn lookup(&self, _req: &Request, _parent: INodeNo, _name: &std::ffi::OsStr, reply: ReplyEntry) {
        reply.error(Errno::ENOENT);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        if ino == INodeNo::ROOT {
            reply.attr(&TTL, &self.root_attr());
        } else {
            reply.error(Errno::ENOENT);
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
        if ino != INodeNo::ROOT {
            reply.error(Errno::ENOENT);
            return;
        }
        for (i, name) in [".", ".."].iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo::ROOT, (i + 1) as u64, FileType::Directory, name) {
                break;
            }
        }
        reply.ok();
    }
}
