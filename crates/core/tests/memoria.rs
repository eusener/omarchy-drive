//! Medição de memória dos passos de leitura de um ciclo sobre um estado real.
//! Só lê: não executa ações nem fala com o provedor.
//!
//! ```bash
//! cp ~/.local/state/omarchy-drive/pairs/<par>.sqlite* /tmp/x/
//! OMARCHY_DRIVE_BENCH_DB=/tmp/x/<par>.sqlite OMARCHY_DRIVE_BENCH_LOCAL=~/GoogleDrive \
//!   cargo test -p omarchy-drive-core --release --test memoria -- --ignored --nocapture
//! ```

use omarchy_drive_core::ignore::Ignore;
use omarchy_drive_core::planner::{self, Snapshot};
use omarchy_drive_core::state::State;
use omarchy_drive_core::tree::RemoteTree;
use omarchy_drive_core::{HashKind, scan};

fn rss_mb() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            / 1024
    };
    (kb("VmRSS:"), kb("VmHWM:"))
}

fn marca(passo: &str) {
    let (rss, pico) = rss_mb();
    println!("{passo:<40} RSS {rss:>5} MB   pico {pico:>5} MB");
}

#[test]
#[ignore]
fn bench_memoria_ciclo_real() {
    let (Ok(db), Ok(local)) = (
        std::env::var("OMARCHY_DRIVE_BENCH_DB"),
        std::env::var("OMARCHY_DRIVE_BENCH_LOCAL"),
    ) else {
        eprintln!("defina OMARCHY_DRIVE_BENCH_DB e OMARCHY_DRIVE_BENCH_LOCAL");
        return;
    };
    let local = std::path::PathBuf::from(local);
    marca("início");
    let st = State::open(std::path::Path::new(&db)).unwrap();
    let root = st.get("root_id").unwrap().expect("sem root_id");
    let ignore = Ignore::new(&[], &[]).unwrap();

    let items = st.load_remote().unwrap();
    println!("itens remotos: {}", items.len());
    marca("load_remote");
    let tree = RemoteTree::new(root, items);
    marca("RemoteTree::new");
    let (remote, _) = tree.into_entries(&ignore);
    marca("tree.into_entries");
    let base = st.load_base().unwrap();
    println!("base: {}", base.len());
    marca("load_base");
    let scanned = scan::scan(&local, &ignore, &base, HashKind::Md5);
    println!("locais: {}", scanned.entries.len());
    marca("scan completo");
    let cache = scanned.entries.clone();
    marca("entries.clone (cache)");
    let snap = Snapshot {
        base,
        local: scanned.entries,
        remote,
    };
    let plan = planner::plan_checked(snap, |_| Ok(()));
    println!("ações: {}", plan.actions.len());
    marca("plan (consome o snapshot)");
    drop((plan, cache));
    marca("depois de liberar tudo");
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe { malloc_trim(0) };
    marca("depois de malloc_trim");
}
