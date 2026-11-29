# Tasks

## 1. Disponibilidade por item (núcleo e FUSE)

- [x] 1.1 Criar `core::ondemand::availability` com o estado de cada nó (`syncing` > `pinned` > `offline` > `cloud`, pastas `pinned` só por fixação própria ou de ancestral) e a listagem de uma pasta (nome, pasta, tamanho, estado; limite com total); verificar com testes da precedência e da herança de fixação
- [x] 1.2 Implementar `OnDemandPair::free` (desafixa o item e os fixados abaixo; tira do cache os limpos e fechados; marca os abertos para sair ao fechar; mantém os sujos) e a marca de saída em `ContentCache::closed`; verificar com testes de pasta com arquivo sujo, arquivo aberto liberado ao fechar e uso do cache caindo na medida
- [x] 1.3 Implementar no FUSE `getxattr`/`listxattr` de `user.omarchy-drive.state` e recusa de `setxattr`/`removexattr` (`EPERM` para o nome, `ENOTSUP`/`ENODATA` para outros); verificar com teste de integração que lê o atributo de um arquivo em cache (`offline`) e de um fora do cache (`cloud`) e falha ao gravar

## 2. Daemon, IPC e CLI de disponibilidade

- [x] 2.1 Publicar o `Arc<OnDemandPair>` de cada par montado no `Supervisor` e acrescentar ao socket `ListDir`, `Availability` e `SetCacheLimit`, com `cache_limit` atômico e a recarga parcial ignorando mudança só de `cache_max_bytes`; verificar com teste do `reload` (limite novo não reinicia o par) e chamando as requisições contra o daemon real
- [x] 2.2 Implementar na CLI `ls <caminho> [--json] [--limit]`, `free <caminho>` e `pair set <par> --cache-max <GB>`, passando pelo daemon quando ele roda e direto no estado quando não; `pin`/`unpin` também passam pelo daemon; verificar com testes da resolução de caminho (dentro e fora de par sob demanda) e rodando os comandos no par `onedrive`
- [x] 2.3 Documentar no README (Uso e Arquivos sob demanda) os estados, `ls`, `free`, `pair set` e o atributo estendido; verificar rodando os comandos exatamente como documentados

## 3. Troca de modo

- [x] 3.1 Implementar a estimativa da troca (reaproveitado, a baixar, espaço livre via `statvfs`) e as pré-condições (diário vazio no sob demanda; ciclo completo com plano vazio, sem retenção nem falhas no espelho; listagem em andamento conta como pendência); verificar com testes de cada recusa e da estimativa com `include`
- [x] 3.2 Implementar a conversão espelho → sob demanda (arquivos da `base` para `cache/<ino>` com entrada limpa, atalhos nativos apagados, sobras para `sobras/<par>/<data>/`, pastas vazias removidas, `base` limpa, fallback de cópia com hash em `EXDEV`); verificar com teste ponta a ponta no `MemProvider`: espelho sincronizado, conversão, visão sob demanda com os mesmos arquivos em cache e nenhum `download()`
- [x] 3.3 Implementar a conversão sob demanda → espelho (cache para os caminhos da visão com mtime remoto e `base` preenchida; tabelas `od_*` e cache apagados); verificar com teste ponta a ponta: o primeiro ciclo do espelho baixa só os arquivos fora do cache e não gera conflito nem upload
- [x] 3.4 Tornar as duas conversões retomáveis por `kv.converting`, retomando na partida do par; verificar com testes que interrompem a conversão no meio (falha injetada) e conferem que a retomada termina sem perder arquivos
- [x] 3.5 Expor a troca no daemon (`SwitchMode`: para o par, converte, grava `mode`, reinicia) e na CLI (`pair mode <par> <mirror|on-demand> [--dry-run] [--json]`, local sem daemon), com o status indicando a troca em andamento; verificar trocando um par de teste real nos dois sentidos e conferindo arquivos, cache e downloads

## 4. Painel

- [x] 4.1 Criar `CliCall.qml` (`Process` + `StdioCollector`), as validações de `ls --json` e `pair mode --dry-run --json` no `Model.js` e o `install.sh` copiando `*.qml`; verificar com testes do `Model.js` no node (saídas válidas, truncadas e maliciosas) e `qmllint`
- [x] 4.2 Separar o painel em `PairCard.qml` (modo, conta, estado, barra de cache, pendências, ações) e `AccountRow.qml` ("Adicionar pasta" com escolha de modo, padrão sob demanda, pasta sugerida); verificar com `qmllint` e o painel real com um par espelho e um sob demanda
- [x] 4.3 Criar `PairSettings.qml` (modo com confirmação mostrando a estimativa, limite do cache, "Liberar espaço", "Manter tudo offline", remover com confirmação, mensagem de recusa no cartão); verificar no painel real ajustando o limite e simulando a troca de modo
- [x] 4.4 Criar `FileBrowser.qml` (caminho clicável, lista até 500 itens com aviso do restante, ícone de estado, tamanho, ação por item, releitura depois da ação); verificar no painel real navegando no par `onedrive`, fixando e liberando um arquivo
- [x] 4.5 Adicionar as strings novas em `i18n/pt-BR.json` e `i18n/en.json`; verificar o painel nos dois idiomas e `jq empty` nos arquivos

## 5. Validação real

- [x] 5.1 Num par de teste do Google Drive: espelho com arquivos → sob demanda (sem downloads, mesmos arquivos) → fixar e liberar pelo painel → sob demanda → espelho (baixa só o que falta, sem conflitos); verificar pela API do Drive que nada foi apagado nem reenviado
- [x] 5.2 Repetir a 5.1 num par de teste do OneDrive e conferir o atributo estendido com `getfattr` e o navegador do painel no par `onedrive` real; verificar pela API do Graph
- [x] 5.3 Rodar `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `qmllint` e atualizar o roadmap; verificar a saída

## Workflow follow-up

- Arquivar `proximos-passos-paridade` e `arquivos-sob-demanda-fuse` antes desta, para os specs base existirem em `openspec/specs/`.
- Arquivar esta change depois da validação real.
