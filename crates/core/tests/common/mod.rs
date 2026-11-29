//! Provedor em memória compartilhado pelos testes de integração do núcleo.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use async_trait::async_trait;
use omarchy_drive_core::hash::hash_bytes;
use omarchy_drive_core::oauth::AuthError;
use omarchy_drive_core::{
    ChangeBatch, FileVersion, HashKind, Provider, Quota, RemoteItem, shortcut,
};

#[derive(Default)]
pub struct Inner {
    pub items: HashMap<String, (RemoteItem, Vec<u8>)>,
    pub log: Vec<String>,
    pub next_id: u64,
    /// Versões anteriores de cada item: (revisão, mtime, conteúdo).
    pub history: HashMap<String, Vec<(String, i64, Vec<u8>)>>,
}

#[derive(Default)]
pub struct MemProvider {
    pub inner: Mutex<Inner>,
    pub downloads: AtomicUsize,
    pub uploads: AtomicUsize,
    /// Simula o provedor recusando o refresh token.
    pub auth_expired: std::sync::atomic::AtomicBool,
    /// Próxima consulta de mudanças responde "cursor inválido" (410 do Graph).
    pub reset_next: std::sync::atomic::AtomicBool,
    /// Recusa nomes com `:` (como o OneDrive).
    pub strict_names: std::sync::atomic::AtomicBool,
    /// Listagens completas feitas.
    pub listings: AtomicUsize,
    /// Downloads de itens com este nome falham (ex.: arquivo bloqueado pelo
    /// provedor, como o `cannotDownloadAbusiveFile` do Drive).
    pub refuse_download: Mutex<Option<String>>,
    /// Tentativas de download, inclusive as recusadas.
    pub download_attempts: AtomicUsize,
    /// Downloads entregam conteúdo diferente do remoto (hash não confere).
    pub corrupt_download: std::sync::atomic::AtomicBool,
    /// Atraso de cada download, em milissegundos.
    pub download_delay_ms: std::sync::atomic::AtomicU64,
    /// Sem rede: toda chamada que iria ao provedor falha.
    pub offline: std::sync::atomic::AtomicBool,
    /// Envios de itens com este nome falham com erro do provedor (não de rede).
    pub refuse_upload: Mutex<Option<String>>,
    /// Itens mandados para a lixeira.
    pub trashed: AtomicUsize,
    /// Restaurações falham depois de ler a versão (falha no meio).
    pub fail_restore: std::sync::atomic::AtomicBool,
    /// Listagem completa em páginas deste tamanho (0 = tudo de uma vez).
    pub list_page: AtomicUsize,
    /// Como o Drive: a revisão sobe sozinha logo depois do envio, sem mudar o
    /// conteúdo (a resposta do envio ainda traz a anterior).
    pub bump_rev_after_upload: std::sync::atomic::AtomicBool,
}

impl MemProvider {
    fn check_online(&self) -> Result<()> {
        if self.offline.load(Ordering::SeqCst) {
            bail!("error sending request: dns error: sem rede");
        }
        Ok(())
    }
}

impl MemProvider {
    pub fn new() -> Arc<Self> {
        let p = Self::default();
        p.inner.lock().unwrap().items.insert(
            "root".into(),
            (
                RemoteItem {
                    id: "root".into(),
                    parent_id: None,
                    name: "".into(),
                    is_dir: true,
                    size: 0,
                    mtime_ms: 0,
                    rev: "0".into(),
                    hash: None,
                    native: false,
                },
                vec![],
            ),
        );
        Arc::new(p)
    }

    pub fn touch(inner: &mut Inner, id: &str) {
        inner.log.push(id.to_string());
    }

    pub fn find(inner: &Inner, path: &str) -> Option<String> {
        let mut cur = "root".to_string();
        for seg in path.split('/') {
            cur = inner
                .items
                .values()
                .find(|(i, _)| i.parent_id.as_deref() == Some(&cur) && i.name == seg)?
                .0
                .id
                .clone();
        }
        Some(cur)
    }

    pub fn new_item(
        inner: &mut Inner,
        parent: &str,
        name: &str,
        is_dir: bool,
        data: &[u8],
    ) -> RemoteItem {
        inner.next_id += 1;
        let id = format!("id{}", inner.next_id);
        let item = RemoteItem {
            id: id.clone(),
            parent_id: Some(parent.into()),
            name: name.into(),
            is_dir,
            size: data.len() as u64,
            mtime_ms: 1_600_000_000_000 + inner.next_id as i64 * 1000,
            rev: "1".into(),
            hash: (!is_dir).then(|| hash_bytes(HashKind::Md5, data)),
            native: false,
        };
        inner
            .items
            .insert(id.clone(), (item.clone(), data.to_vec()));
        Self::touch(inner, &id);
        item
    }

    /// Guarda o conteúdo atual no histórico antes de uma escrita por cima.
    pub fn archive_version(inner: &mut Inner, id: &str) {
        if let Some((it, d)) = inner.items.get(id) {
            let entry = (it.rev.clone(), it.mtime_ms, d.clone());
            inner.history.entry(id.to_string()).or_default().push(entry);
        }
    }

    /// Simula outro dispositivo gravando um arquivo no drive.
    pub fn remote_write(&self, path: &str, data: &[u8]) {
        let mut g = self.inner.lock().unwrap();
        let mut parent = "root".to_string();
        let segs: Vec<&str> = path.split('/').collect();
        for (i, seg) in segs.iter().enumerate() {
            let partial = segs[..=i].join("/");
            let last = i == segs.len() - 1;
            match Self::find(&g, &partial) {
                Some(id) if last => {
                    Self::archive_version(&mut g, &id);
                    let (it, d) = g.items.get_mut(&id).unwrap();
                    *d = data.to_vec();
                    it.size = data.len() as u64;
                    it.hash = Some(hash_bytes(HashKind::Md5, data));
                    it.rev = (it.rev.parse::<u64>().unwrap() + 1).to_string();
                    it.mtime_ms += 1000;
                    Self::touch(&mut g, &id);
                }
                Some(id) => parent = id,
                None => {
                    parent =
                        Self::new_item(&mut g, &parent, seg, !last, if last { data } else { b"" })
                            .id
                }
            }
        }
    }

    /// Cria um Google Doc nativo (já mapeado: nome com `.gdoc`, hash do atalho).
    pub fn remote_native_doc(&self, name: &str) {
        let mut g = self.inner.lock().unwrap();
        let file = format!("{name}.gdoc");
        let mut it = Self::new_item(&mut g, "root", &file, false, b"");
        let bytes = shortcut::content(&it.id, &file);
        it.native = true;
        it.size = bytes.len() as u64;
        it.hash = Some(hash_bytes(HashKind::Md5, &bytes));
        g.items.insert(it.id.clone(), (it.clone(), Vec::new()));
        Self::touch(&mut g, &it.id);
    }

    pub fn remote_rename(&self, path: &str, new_name: &str) {
        let mut g = self.inner.lock().unwrap();
        let id = Self::find(&g, path).unwrap();
        let it = &mut g.items.get_mut(&id).unwrap().0;
        it.name = new_name.into();
        // Como o Google Drive: renomear incrementa a versão.
        it.rev = (it.rev.parse::<u64>().unwrap() + 1).to_string();
        Self::touch(&mut g, &id);
    }

    pub fn remote_read(&self, path: &str) -> Option<Vec<u8>> {
        let g = self.inner.lock().unwrap();
        Self::find(&g, path).map(|id| g.items[&id].1.clone())
    }

    pub fn remote_names(&self) -> Vec<String> {
        let g = self.inner.lock().unwrap();
        let mut v: Vec<String> = g
            .items
            .values()
            .filter(|(i, _)| i.id != "root")
            .map(|(i, _)| i.name.clone())
            .collect();
        v.sort();
        v
    }
}

#[async_trait]
impl Provider for MemProvider {
    fn name(&self) -> &'static str {
        "mem"
    }
    fn hash_kind(&self) -> HashKind {
        HashKind::Md5
    }
    async fn resolve_folder(&self, path: &str) -> Result<RemoteItem> {
        assert_eq!(path, "");
        Ok(self.inner.lock().unwrap().items["root"].0.clone())
    }
    async fn start_cursor(&self, _root: &str) -> Result<String> {
        Ok(self.inner.lock().unwrap().log.len().to_string())
    }
    async fn list_tree(&self, root: &str) -> Result<Vec<RemoteItem>> {
        // Descendentes de `root` (a raiz do par ou uma subpasta).
        self.listings.fetch_add(1, Ordering::SeqCst);
        let g = self.inner.lock().unwrap();
        let mut out = Vec::new();
        let mut stack = vec![root.to_string()];
        while let Some(cur) = stack.pop() {
            for (i, _) in g
                .items
                .values()
                .filter(|(i, _)| i.parent_id.as_deref() == Some(&cur))
            {
                stack.push(i.id.clone());
                out.push(i.clone());
            }
        }
        Ok(out)
    }
    async fn list_tree_progress(
        &self,
        root: &str,
        on_batch: omarchy_drive_core::provider::ListProgress<'_>,
    ) -> Result<Vec<RemoteItem>> {
        let all = self.list_tree(root).await?;
        let page = self.list_page.load(Ordering::SeqCst);
        if page == 0 {
            on_batch(&all);
        } else {
            for chunk in all.chunks(page) {
                on_batch(chunk);
            }
        }
        Ok(all)
    }
    async fn changes(&self, _root: &str, cursor: &str) -> Result<ChangeBatch> {
        self.check_online()?;
        if self.auth_expired.load(Ordering::SeqCst) {
            return Err(anyhow::Error::from(AuthError::Expired(
                "Token has been expired or revoked.".into(),
            ))
            .context("listando mudanças"));
        }
        if self.reset_next.swap(false, Ordering::SeqCst) {
            return Ok(ChangeBatch {
                reset: true,
                ..Default::default()
            });
        }
        let g = self.inner.lock().unwrap();
        let from: usize = cursor.parse()?;
        let mut b = ChangeBatch {
            cursor: g.log.len().to_string(),
            ..Default::default()
        };
        for id in &g.log[from..] {
            match g.items.get(id) {
                Some((i, _)) => b.upserts.push(i.clone()),
                None => b.removed.push(id.clone()),
            }
        }
        Ok(b)
    }
    async fn download(&self, item: &RemoteItem, dest: &Path) -> Result<()> {
        if item.native {
            // Como o provedor do Google: atalho gerado localmente, sem rede.
            std::fs::write(dest, shortcut::content(&item.id, &item.name))?;
            return Ok(());
        }
        self.download_attempts.fetch_add(1, Ordering::SeqCst);
        if self.refuse_download.lock().unwrap().as_deref() == Some(item.name.as_str()) {
            bail!("HTTP 403 Forbidden: {{\n  \"reason\": \"cannotDownloadAbusiveFile\"\n}}");
        }
        if self.offline.load(Ordering::SeqCst) {
            bail!("error sending request: dns error: sem rede");
        }
        self.downloads.fetch_add(1, Ordering::SeqCst);
        let delay = self.download_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let mut data = self.inner.lock().unwrap().items[&item.id].1.clone();
        if self.corrupt_download.load(Ordering::SeqCst) {
            data.push(b'!');
        }
        std::fs::write(dest, data)?;
        Ok(())
    }
    async fn upload(
        &self,
        parent: &str,
        name: &str,
        src: &Path,
        mtime_ms: i64,
        existing: Option<&str>,
    ) -> Result<RemoteItem> {
        self.check_online()?;
        if self.refuse_upload.lock().unwrap().as_deref() == Some(name) {
            bail!("HTTP 400 Bad Request: item recusado pelo provedor");
        }
        self.uploads.fetch_add(1, Ordering::SeqCst);
        let data = std::fs::read(src)?;
        let mut g = self.inner.lock().unwrap();
        let item = match existing {
            Some(id) => {
                Self::archive_version(&mut g, id);
                let (it, d) = g.items.get_mut(id).unwrap();
                *d = data.clone();
                it.size = data.len() as u64;
                it.hash = Some(hash_bytes(HashKind::Md5, &data));
                it.rev = (it.rev.parse::<u64>().unwrap() + 1).to_string();
                it.mtime_ms = mtime_ms;
                let it = it.clone();
                Self::touch(&mut g, id);
                it
            }
            None => {
                let mut it = Self::new_item(&mut g, parent, name, false, &data);
                it.mtime_ms = mtime_ms;
                g.items.get_mut(&it.id).unwrap().0.mtime_ms = mtime_ms;
                it
            }
        };
        if self.bump_rev_after_upload.load(Ordering::SeqCst) {
            let (it, _) = g.items.get_mut(&item.id).unwrap();
            it.rev = (it.rev.parse::<u64>().unwrap() + 1).to_string();
            Self::touch(&mut g, &item.id);
        }
        Ok(item)
    }
    async fn create_folder(&self, parent: &str, name: &str) -> Result<RemoteItem> {
        self.check_online()?;
        let mut g = self.inner.lock().unwrap();
        Ok(Self::new_item(&mut g, parent, name, true, b""))
    }
    async fn move_item(&self, id: &str, parent: &str, name: &str) -> Result<RemoteItem> {
        self.check_online()?;
        let mut g = self.inner.lock().unwrap();
        let Some((it, _)) = g.items.get_mut(id) else {
            bail!("404")
        };
        it.parent_id = Some(parent.into());
        if it.native {
            // O Drive guarda o nome sem extensão; o mapeamento devolve com ".gdoc".
            assert!(
                !shortcut::is_shortcut_path(name),
                "nome com extensão enviado ao Drive: {name}"
            );
            it.name = format!("{name}.gdoc");
        } else {
            it.name = name.into();
        }
        let it = it.clone();
        Self::touch(&mut g, id);
        Ok(it)
    }
    async fn trash(&self, id: &str) -> Result<()> {
        self.check_online()?;
        self.trashed.fetch_add(1, Ordering::SeqCst);
        let mut g = self.inner.lock().unwrap();
        // Remove o item e a subárvore.
        let mut stack = vec![id.to_string()];
        while let Some(cur) = stack.pop() {
            let kids: Vec<String> = g
                .items
                .values()
                .filter(|(i, _)| i.parent_id.as_deref() == Some(&cur))
                .map(|(i, _)| i.id.clone())
                .collect();
            stack.extend(kids);
            g.items.remove(&cur);
            Self::touch(&mut g, &cur);
        }
        Ok(())
    }
    async fn quota(&self) -> Result<Quota> {
        Ok(Quota {
            used: 0,
            total: None,
        })
    }
    async fn versions(&self, item: &RemoteItem) -> Result<Vec<FileVersion>> {
        self.check_online()?;
        let g = self.inner.lock().unwrap();
        let (cur, data) = g
            .items
            .get(&item.id)
            .ok_or_else(|| anyhow::anyhow!("404"))?;
        let mut out = vec![FileVersion {
            id: cur.rev.clone(),
            modified_ms: cur.mtime_ms,
            size: Some(data.len() as u64),
            hash: Some(hash_bytes(HashKind::Md5, data)),
            author: Some("teste".into()),
            current: true,
        }];
        for (rev, mtime, d) in g.history.get(&item.id).into_iter().flatten().rev() {
            out.push(FileVersion {
                id: rev.clone(),
                modified_ms: *mtime,
                size: Some(d.len() as u64),
                hash: Some(hash_bytes(HashKind::Md5, d)),
                author: None,
                current: false,
            });
        }
        Ok(out)
    }
    async fn download_version(
        &self,
        item: &RemoteItem,
        version_id: &str,
        dest: &Path,
    ) -> Result<()> {
        self.check_online()?;
        let data = {
            let g = self.inner.lock().unwrap();
            let (cur, d) = g
                .items
                .get(&item.id)
                .ok_or_else(|| anyhow::anyhow!("404"))?;
            if cur.rev == version_id {
                d.clone()
            } else {
                g.history
                    .get(&item.id)
                    .and_then(|h| h.iter().find(|(r, _, _)| r == version_id))
                    .map(|(_, _, d)| d.clone())
                    .ok_or_else(|| anyhow::anyhow!("HTTP 404 Not Found: versão não encontrada"))?
            }
        };
        let mut data = data;
        if self.corrupt_download.load(Ordering::SeqCst) {
            data.push(b'!');
        }
        std::fs::write(dest, data)?;
        Ok(())
    }
    async fn restore_version(&self, item: &RemoteItem, version_id: &str) -> Result<RemoteItem> {
        self.check_online()?;
        let tmp = tempfile::NamedTempFile::new()?;
        self.download_version(item, version_id, tmp.path()).await?;
        if self.fail_restore.load(Ordering::SeqCst) {
            bail!("error sending request: falha simulada no meio da restauração");
        }
        let data = std::fs::read(tmp.path())?;
        let mut g = self.inner.lock().unwrap();
        Self::archive_version(&mut g, &item.id);
        let (it, d) = g
            .items
            .get_mut(&item.id)
            .ok_or_else(|| anyhow::anyhow!("404"))?;
        *d = data.clone();
        it.size = data.len() as u64;
        it.hash = Some(hash_bytes(HashKind::Md5, &data));
        it.rev = (it.rev.parse::<u64>().unwrap() + 1).to_string();
        it.mtime_ms += 1000;
        let it = it.clone();
        Self::touch(&mut g, &item.id);
        Ok(it)
    }
    async fn web_link(&self, item: &RemoteItem) -> Result<String> {
        Ok(format!("https://mem.example/item/{}", item.id))
    }
    fn validate_name(&self, path: &str) -> std::result::Result<(), String> {
        if self.strict_names.load(Ordering::SeqCst) && path.contains(':') {
            return Err("o OneDrive não aceita o caractere :".into());
        }
        Ok(())
    }
}
