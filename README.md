# omarchy-drive

Sincronização bidirecional de **Google Drive** e **OneDrive** para o Omarchy, em Rust.
É um espelho local no estilo Insync: pastas reais no disco, sincronizadas nos dois sentidos,
com daemon systemd, CLI e widget na barra do Omarchy.

## Arquitetura

```
crates/
  core/               modelo, trait Provider, planejador de 3 vias, estado SQLite,
                      motor, OAuth (PKCE + loopback), HTTP com retry
  provider-gdrive/    Google Drive API v3 (changes.list, upload resumable, md5)
  provider-onedrive/  Microsoft Graph (delta, upload session, quickXorHash)
  app/                binário `omarchy-drive`: CLI + daemon + socket de controle
shell-plugin/         widget Quickshell da barra (lê status.json)
packaging/            unidade systemd --user
```

**Como um ciclo funciona:**

1. Busca as mudanças remotas de forma incremental (cursor de `changes`/`delta`) e
   atualiza a árvore remota (id → pai/nome) salva em SQLite.
2. Varre a pasta local. Normalmente só os caminhos que o inotify reportou são relidos do disco;
   um ciclo disparado só pelo remoto nem lê o disco. A varredura completa acontece na partida,
   em "sincronizar agora", quando a fila do inotify estoura, na volta da suspensão, a cada 6 h e,
   sempre, em pares com `--full-scan-only` (pastas de rede). O hash só é recalculado quando o
   tamanho ou o mtime mudam.

   Medição numa árvore de 51 mil entradas, com o cache de disco quente
   (`cargo test -p omarchy-drive-core --release bench_ -- --ignored --nocapture`):
   varredura completa em 216 ms; parcial com 1 arquivo editado em 15 ms (a maior parte disso é
   copiar o estado anterior). Com o disco frio, a completa leva bem mais, e a parcial quase não muda.
3. O **planejador** (`core/src/planner.rs`, função pura) compara três estados: a **base**
   (último estado sincronizado), o **local** e o **remoto**. Ele decide:
   upload/download, renames e moves (por id remoto e por inode local, sem retransferir),
   conflitos e exclusões.
4. O motor executa as ações, com transferências em paralelo, e confere tudo de novo antes
   de qualquer passo destrutivo.

**Garantias de segurança** (cobertas por testes):

- Se os dois lados editaram, as **duas versões são mantidas**: `arquivo (conflito host data).ext`.
- Se um lado editou e o outro apagou, a edição vence e o arquivo é restaurado.
- Exclusões vão para a lixeira: freedesktop no local, lixeira do provedor no remoto.
- **Exclusão em massa** (acima de `max_deletes_without_confirm`, padrão 50) fica retida até
  rodar `omarchy-drive confirm <par>`.
- Se a pasta local está ausente ou ilegível (disco desmontado), o ciclo é abortado. Isso nunca
  vira "apagar tudo no remoto".
- Arquivos sendo escritos (mtime < 2 s), pastas ilegíveis e erros de leitura ficam **fora** do
  ciclo. Eles nunca são tratados como apagados.
- Downloads são gravados num arquivo temporário, conferidos pelo hash e só então renomeados
  atomicamente. Se o arquivo local mudar no meio, o download é abortado.

## Instalação

```bash
./install.sh
```

O script compila em release e instala `~/.local/bin/omarchy-drive`, a unidade systemd do
usuário e o plugin em `~/.config/omarchy/plugins/omarchy-drive.status`.

## Credenciais OAuth (uma vez)

Os apps pagos usam um client OAuth próprio, já verificado pelo Google e pela Microsoft.
Aqui você usa o seu.

**Client padrão (opcional).** Quem compila pode embutir um client no binário: copie
`packaging/oauth.env.example` para `packaging/oauth.env` (fora do git), preencha e rode
`./install.sh`. Com ele, "Conectar Google Drive" no painel funciona sem `setup`. Um client
configurado com `setup` tem prioridade para contas novas, e cada conta continua usando o client
que a autorizou (campo `client_id` da conta no `config.toml`).

**Google Drive**

1. Acesse <https://console.cloud.google.com/>, crie um projeto e ative a **Google Drive API**.
2. Em *Google Auth Platform → Branding*, preencha a página inicial e a política de privacidade
   (as do projeto: <https://eusener.github.io/omarchy-drive/> e `.../privacy.html`) e o domínio
   autorizado. Em *Público-alvo*, publique o app ("Em produção"). Sem verificação do Google, ele
   funciona para até 100 usuários, com o aviso de "app não verificado", e o login **não vence**.
   Se o app ficar em modo de teste, o refresh token expira em 7 dias (renove com
   `omarchy-drive account reauth <conta>` ou pelo painel). Tokens emitidos em modo de teste
   continuam vencendo mesmo depois da publicação: reconecte a conta uma vez depois de publicar.
3. Em *Clientes → Criar cliente*, escolha o tipo **App para computador**.
4. `omarchy-drive setup google --client-id <id> --client-secret <secret>`

**OneDrive**

1. Acesse <https://entra.microsoft.com/> → *Registros de aplicativo → Novo registro*.
   Em tipos de conta, escolha "Contas em qualquer diretório organizacional e contas pessoais
   da Microsoft".
2. Em *Autenticação*, adicione a plataforma **Aplicativos móveis e da área de trabalho** com o
   redirect `http://localhost` e ative **Permitir fluxos de clientes públicos**.
3. `omarchy-drive setup microsoft --client-id <id do aplicativo>`

## Uso

```bash
omarchy-drive account connect --provider gdrive         # abre o navegador; nome vem do e-mail
omarchy-drive account add trabalho --provider onedrive   # o mesmo, escolhendo o nome
omarchy-drive account reauth pessoal                     # token vencido/revogado; pares intactos
omarchy-drive account cancel                             # cancela uma autorização em andamento
omarchy-drive account remove pessoal --with-pairs        # remove conta e pares; arquivos ficam

omarchy-drive pair add drive    --account pessoal  --local ~/GoogleDrive
omarchy-drive pair add docs     --account trabalho --local ~/OneDrive/Docs --remote Documentos
omarchy-drive pair add fotos    --account pessoal  --local ~/Fotos --remote Fotos --download-only
omarchy-drive pair add seletivo --account pessoal  --local ~/Drive2 --include Projetos --include Notas
omarchy-drive pair add nas      --account pessoal  --local /mnt/nas/Drive --full-scan-only  # pasta de rede
omarchy-drive pair add tudo     --account trabalho --local ~/OneDrive --on-demand  # sob demanda (pasta vazia)

systemctl --user enable --now omarchy-drive
omarchy bar put omarchy-drive.status --section right

omarchy-drive status            # ou --json
omarchy-drive sync [par]        # força um ciclo (roda local se o daemon estiver parado)
omarchy-drive pause|resume [par]
omarchy-drive conflicts [--clear]
omarchy-drive confirm <par>     # libera exclusão em massa retida (--undo desiste dela; sob demanda)
omarchy-drive ls ~/OneDrive/Projetos      # estado de cada item, nos dois modos (--json para scripts)
omarchy-drive pin ~/OneDrive/Projetos     # "Sempre manter offline": baixa e não sai do cache
omarchy-drive unpin ~/OneDrive/Projetos   # volta a poder sair do cache
omarchy-drive free ~/OneDrive/Projetos    # "Liberar espaço": desafixa e tira do cache
omarchy-drive pair set onedrive --cache-max 20   # limite do cache em GB (vale sem remontar)
omarchy-drive cache [par] [--clear]       # uso do cache; --clear libera o que pode ser baixado de novo
omarchy-drive pair remove <par> --force   # sob demanda com envios pendentes (edições ficam no cache)
omarchy-drive versions ~/GoogleDrive/plano.md            # versões guardadas pelo provedor (--json)
omarchy-drive restore ~/GoogleDrive/plano.md <versão>    # volta a uma versão (--expect-current <atual>)
omarchy-drive save-version ~/GoogleDrive/plano.md <versão> [destino]  # cópia fora dos pares
omarchy-drive link ~/GoogleDrive/plano.md [--copy|--open]  # link na web; --copy usa o wl-copy
journalctl --user -u omarchy-drive -f
```

**Google Docs, Planilhas e Apresentações** aparecem na pasta local como atalhos
(`Relatório.gdoc`, `Orçamento.gsheet`, `Aula.gslides`...), arquivos de menos de 1 KB que abrem o
documento no navegador com dois cliques. Renomear, mover ou apagar o atalho faz o mesmo com o
documento no Drive (exclusão vai para a lixeira). Editar o conteúdo do atalho não tem efeito: ele é
restaurado. Um atalho copiado de outro lugar, sem documento correspondente no Drive, é ignorado e
aparece como aviso no status.

**Arquivos sob demanda** (`--on-demand`): a pasta do par vira uma montagem FUSE que
mostra o drive inteiro sem ocupar espaço. Cada arquivo é baixado quando é aberto (abrir espera o
download; acima de 50 MB aparece uma notificação) e fica num cache local com limite
(`cache_max_bytes`, padrão 10 GiB, em `[settings]` ou por par), em
`~/.local/state/omarchy-drive/cache/<par>/`. Os menos usados saem do cache quando ele enche; os
fixados com `pin`, os abertos e as edições ainda não enviadas nunca saem. Dá para criar, editar,
renomear e apagar normalmente: as alterações são enviadas em segundo plano, 2 s depois de o arquivo
ser fechado, com as mesmas garantias do modo espelho (conflito mantém as duas versões, exclusão vai
para a lixeira, mais de `max_deletes_without_confirm` exclusões em 10 s ficam retidas até `confirm`).
Sem rede, navegar e abrir o que está no cache continua funcionando e as edições esperam numa fila.
Cada item tem um estado: **na nuvem** (`cloud`, abrir baixa), **offline** (`offline`, em cache, pode
sair quando o espaço for preciso), **sempre offline** (`pinned`, fixado por ele ou por uma pasta acima)
e **enviando** (`syncing`, alteração ainda não enviada). O estado aparece no `ls`, no painel e, para
qualquer gerenciador de arquivos ou script, no atributo estendido somente leitura
`user.omarchy-drive.state` (`getfattr -n user.omarchy-drive.state --only-values arquivo`). "Liberar
espaço" nunca descarta edições pendentes, e um arquivo aberto sai do cache só quando é fechado.
Miniaturas e indexadores não disparam downloads: a montagem aparece como `fuse.sshfs` para o GIO, que
a trata como remota (com miniaturas "só locais", o padrão do Nautilus, elas não são geradas ali), e
processos como o localsearch recebem "permissão negada" ao abrir o que não está em cache; outros
programas podem ser acrescentados em `ondemand_background_readers`. A primeira montagem lista o drive
inteiro (cerca de 2 minutos para 40 mil itens no OneDrive): a pasta vai se preenchendo enquanto isso,
e o status e o painel mostram quantos itens já chegaram. Depois disso só as mudanças são buscadas. A pasta precisa estar vazia, porque o conteúdo ficaria
escondido sob a montagem. No painel, uma conta do OneDrive sem pares ganha o botão "Mostrar o OneDrive
em ~/OneDrive (sob demanda)".

**Versões e links** valem para arquivos de qualquer par, nos dois modos e nos dois provedores.
`versions` mostra o histórico que o provedor guarda (no Drive, as revisões; no OneDrive, as versões),
com a atual primeiro. `restore` faz uma versão antiga virar a atual sem apagar o histórico, e o par
baixa o conteúdo restaurado logo em seguida. A restauração é recusada se o arquivo tem uma edição
local ainda não enviada, se o par é somente download ou se o arquivo mudou no provedor desde a
listagem (`--expect-current` recebe a versão que era a atual; sem ele, vale a versão lida na hora).
`save-version` grava uma versão antiga fora dos pares, por padrão na pasta de downloads com a data no
nome (`plano (versão 2026-11-10 14-30).md`), sem sobrescrever nada e com o conteúdo conferido.
`link` imprime o link do arquivo ou pasta na web; com `--copy`, o link vai para a área de
transferência, e sem `wl-copy` o comando imprime o link e sai com código 3. Documentos do Google
(`.gdoc`...) têm link, mas o histórico deles fica no Google Docs. Com o daemon rodando, esses comandos
esperam a passada em curso do par (até 60 s; depois, "par ocupado"). No **OneDrive**, cada envio gera
uma única versão: o conteúdo vai pela sessão de upload com a data de modificação no próprio envio,
sem ajuste de data depois (que criava uma segunda versão); se o servidor não aplicar a data, o arquivo
fica com a data do envio, o que só afeta a exibição.

**Na barra:** clique esquerdo abre o painel, clique direito sincroniza, clique do meio
pausa ou retoma. No painel, as teclas são `S` (sincronizar), `P` (pausar/retomar),
`O` (abrir pasta) e `C` (confirmar exclusões retidas).

Configuração: `~/.config/omarchy-drive/config.toml`.

**Tokens** ficam no chaveiro da sessão (Secret Service: gnome-keyring, KWallet), um item por conta
chamado "omarchy-drive: <conta>" (`secret-tool search application omarchy-drive` lista os itens).
Arquivos de token antigos são migrados automaticamente na primeira leitura e apagados depois que o
item é relido do chaveiro. Sem Secret Service na sessão, os tokens ficam em
`~/.local/state/omarchy-drive/tokens/<conta>.json` (permissão 0600, pasta 0700), e
`omarchy-drive status` avisa isso. Com o chaveiro bloqueado, os pares ficam "offline" esperando o
desbloqueio: o omarchy-drive nunca abre o pedido de senha nem cai para arquivo nesse caso.

## Desenvolvimento

```bash
cargo test --workspace     # planejador, hashes, estado e motor ponta a ponta com provedor em memória
cargo clippy --workspace --all-targets
OMARCHY_DRIVE_LOG=debug cargo run -p omarchy-drive -- daemon
```

## Roadmap: paridade com os apps pagos

| Recurso | Status |
|---|---|
| Sync bidirecional, vários pares e várias contas | ✅ |
| Detecção de rename/move sem retransferir | ✅ |
| Conflitos mantendo as duas versões | ✅ |
| Sync seletivo (`--include`), padrões de ignore, somente download | ✅ |
| Lixeira local e remota, proteção contra exclusão em massa | ✅ |
| Upload resumable/chunked, retry com backoff, renovação de token | ✅ |
| Daemon systemd, inotify, notificações de desktop, widget na barra | ✅ |
| Validado contra as APIs reais (Google Drive e OneDrive; os testes automatizados usam provedor em memória e fixtures) | ✅ |
| Tokens no keyring (Secret Service / gnome-keyring), com migração e fallback | ✅ |
| Google Docs/Planilhas/Apresentações como atalhos `.gdoc`/`.gsheet`/`.gslides` | ✅ |
| Exportação de Docs para .docx/.xlsx | ⏳ |
| Drives compartilhados (Google) e SharePoint/bibliotecas (OneDrive) | ⏳ |
| Limite de banda e pausa em rede medida | ⏳ |
| Varredura local incremental pelo inotify, com reconciliação completa periódica | ✅ |
| Emblemas e menus específicos de gerenciadores de arquivos (o estado já é legível por qualquer um via `user.omarchy-drive.state`; "copiar link" e versões já estão no painel e na CLI) | ⏳ |
| Arquivos sob demanda via FUSE (estilo ExpanDrive), com cache, "manter offline" e fila offline | ✅ |
| Troca de modo por par (espelho ↔ sob demanda) sem baixar de novo; "Sempre manter offline" e "Liberar espaço" por arquivo no painel, na CLI e em atributo estendido | ✅ |
| Histórico de versões, "restaurar versão", salvar versão antiga e copiar/abrir link, na CLI e no painel, nos dois modos | ✅ |
| Uma versão por envio no OneDrive (data aplicada no próprio envio) | ✅ |
