//! Montagem real num diretório temporário (pulada sem /dev/fuse).

use omarchy_drive_fuse::{EmptyFs, fuse_available, mount, mount_config};

fn is_mounted(p: &std::path::Path) -> bool {
    let m = std::fs::read_to_string("/proc/self/mounts").unwrap();
    let p = p.to_str().unwrap();
    m.lines().any(|l| l.split(' ').nth(1) == Some(p))
}

#[test]
fn monta_e_desmonta_diretorio_vazio() {
    if !fuse_available() {
        eprintln!("aviso: /dev/fuse ou fusermount3 indisponível; teste pulado");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mnt = dir.path().join("mnt");
    std::fs::create_dir(&mnt).unwrap();
    // SAFETY: getuid/getgid não têm pré-condições.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let m = mount(EmptyFs { uid, gid }, &mnt, &mount_config("teste", false)).unwrap();
    assert!(is_mounted(&mnt), "deveria estar montado");
    let md = std::fs::metadata(&mnt).unwrap();
    assert!(md.is_dir());
    assert_eq!(std::fs::read_dir(&mnt).unwrap().count(), 0);
    m.unmount().unwrap();
    assert!(!is_mounted(&mnt), "deveria ter desmontado");
}
