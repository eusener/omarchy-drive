# Proposal

## Why

Hoje cada par espelha o drive inteiro (ou os subcaminhos de `--include`) no disco. Para drives
grandes, como o OneDrive de teste com 58 GB usados, num notebook com SSD pequeno, isso obriga a
escolher entre não sincronizar ou usar o sync seletivo e perder a visão do resto do drive. Os apps
pagos (ExpanDrive, OneDrive Files On-Demand, Google Drive para desktop) resolvem isso mostrando
a árvore completa e baixando o conteúdo só quando o arquivo é aberto. É o último item grande do
roadmap ("fase 2"), e a base para ele já existe: a árvore remota em SQLite, o cursor incremental,
o download com conferência de hash e a lixeira do provedor.

## What Changes

- Novo modo de par, `mode = "on-demand"` (o atual vira `mode = "mirror"`, que continua sendo o
  padrão). No modo sob demanda, a pasta local do par é um ponto de montagem FUSE montado pelo
  daemon. Ela mostra toda a árvore remota sem ocupar espaço e baixa o conteúdo ao abrir.
- Cache local de conteúdo por par, com limite de tamanho configurável e despejo dos arquivos
  menos usados. Os arquivos fixados ("manter offline"), os arquivos abertos e as edições ainda
  não enviadas nunca são despejados.
- Leitura e escrita: criar, editar, renomear, mover e apagar dentro da montagem. As edições são
  enviadas em segundo plano depois que o arquivo é fechado e fica estável. As garantias atuais
  continuam valendo: conflito mantém as duas versões, exclusão vai para a lixeira do provedor e
  exclusões em massa ficam retidas até `confirm`.
- Funcionamento offline: navegar e abrir o que está no cache continua funcionando. Edições ficam
  numa fila persistente e são enviadas quando a rede volta. Abrir um arquivo fora do cache sem
  rede falha com erro claro, nunca com conteúdo vazio.
- CLI: `pair add --on-demand`, `pin`/`unpin <caminho>`, `cache [--clear]` e `confirm <par> --undo`
  (devolve à montagem as exclusões em massa retidas, em vez de confirmá-las). O status passa a
  mostrar o modo, o uso do cache e os envios pendentes, e o widget exibe essas informações.
- Atalhos de Google Docs (`.gdoc`/`.gsheet`/`.gslides`) aparecem na montagem com o conteúdo
  gerado localmente, sem rede, como no modo espelho.

## Capabilities

### New Capabilities

- `on-demand-files`: montagem FUSE de um par sob demanda. Cobre a navegação pela árvore remota
  sem baixar nada, o download ao abrir com conferência de hash, o cache com limite e despejo,
  a fixação "manter offline", o comportamento offline e a reação a mudanças remotas.
- `on-demand-writeback`: alterações feitas dentro da montagem. Cobre a criação, a edição com
  envio em segundo plano, renames e moves sem retransferir, exclusão para a lixeira, retenção
  de exclusões em massa, conflitos, a fila persistente de envios e a recuperação depois de
  queda do daemon.

### Modified Capabilities

Nenhuma. `openspec/specs/` ainda está vazio, porque a change `proximos-passos-paridade` não
foi arquivada. Os pares no modo espelho não mudam de comportamento.

## Impact

- **Código novo:** a crate `crates/fuse` (`omarchy-drive-fuse`) com o sistema de arquivos FUSE
  sobre a crate `fuser`, e, em `core`, os módulos de cache de conteúdo e de fila de envios,
  testáveis sem FUSE com o `MemProvider`.
- **Código alterado:** `config.rs` (`SyncPair.mode` e `Settings.cache_max_bytes`, com
  compatibilidade para configs antigas), `state.rs` (tabelas de inodes, de cache e da fila),
  `daemon.rs` (montar, desmontar e rodar o laço remoto do par sob demanda no lugar da varredura
  local), `status.rs` (campos novos e opcionais, sem mudar a versão 2), `cli.rs` e o widget
  (`Panel.qml`, `Model.js`, i18n).
- **Dependências:** a crate `fuser` e o pacote `fuse3` do sistema (`fusermount3`, já instalado
  no Omarchy). Não é preciso `user_allow_other`, porque a montagem é só do próprio usuário.
- **Riscos de experiência:** miniaturas do Nautilus e indexadores podem abrir arquivos e
  disparar downloads. O design trata isso, e há tarefa de verificação para o caso.
- **Fora do escopo:** converter um par espelho existente em sob demanda no mesmo lugar (nesta
  change é preciso criar um par novo), leitura por faixas (streaming sem baixar o arquivo
  inteiro), emblemas e menu de contexto no Nautilus (item próprio do roadmap) e suporte a
  macOS/Windows.
