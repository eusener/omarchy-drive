//! Modo sob demanda: a pasta do par é uma montagem FUSE que mostra a árvore
//! remota e baixa o conteúdo ao abrir. Aqui fica a parte sem FUSE (estado,
//! visão, cache e diário), testável com o provedor em memória.

pub mod availability;
pub mod cache;
pub mod journal;
pub mod pair;
pub mod store;
pub mod view;
pub mod writeback;

/// Inode da raiz da montagem (fixo pelo protocolo FUSE).
pub const ROOT_INO: u64 = 1;
