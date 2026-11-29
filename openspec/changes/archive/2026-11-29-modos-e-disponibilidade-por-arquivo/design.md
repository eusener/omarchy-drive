# Design

## Context

Para o porquê, ver proposal.md. O que o código atual oferece e condiciona:

- **Estado comum aos dois modos:** cada par tem um SQLite (`pairs/<par>.sqlite`) com as tabelas
  `remote` (árvore remota), `base` (último estado sincronizado, só no espelho) e `kv` (raiz e
  cursor). O sob demanda acrescenta as tabelas `od_*` (inodes, cache, fixados, diário). A árvore
  remota e o cursor valem para os dois modos, então uma troca de modo não precisa listar o drive de
  novo.
- **Espelho:** a `base` liga cada caminho local a `remote_id`, revisão, hash, tamanho, mtime e
  inode. É com ela que o motor sabe que um arquivo local está em dia.
- **Sob demanda:** o cache guarda arquivos em `~/.local/state/omarchy-drive/cache/<par>/<ino>`,
  com revisão e hash. A visão (`View`) dá o caminho de cada inode, e o `ContentCache` sabe o que
  está aberto.
- **Daemon:** cada par roda numa tarefa com canal de comandos (`PairCmd`). A recarga parcial
  reinicia só os pares cuja configuração mudou. O socket aceita requisições JSON de uma linha e
  responde `{ok, message}`.
- **Widget:** um `Panel.qml` de cerca de 500 linhas que só lê `status.json` e dispara a CLI sem ler
  a saída. O Quickshell oferece `Process` com `StdioCollector` para capturar stdout, como o plugin
  `agents` do Omarchy já faz.
- **Disco:** `$HOME` e `~/.local/state` costumam estar no mesmo sistema de arquivos (aqui, btrfs
  em `/home`), então mover entre a pasta do par e o cache é um `rename`.

## Goals / Non-Goals

**Goals:**
- Trocar de modo em segundos quando tudo já está no disco: só renomear arquivos, sem rede.
- Uma conversão interrompida no meio (queda, falta de energia) é retomada na partida seguinte,
  sem perder arquivos.
- Uma única fonte de verdade para o estado dos itens: o daemon, que conhece arquivos abertos e o
  diário. A CLI e o painel perguntam a ele, e o atributo estendido sai do mesmo cálculo.

**Non-Goals:**
- Converter um par cuja pasta local esteja em outro sistema de arquivos sem o fallback de cópia,
  descrito na Decisão 3.
- Paginação ou busca no navegador do painel (500 itens por pasta, ordenados por nome).
- Mudar a pasta local ou a pasta remota de um par.

## Decisions

### 1. A troca de modo é feita pelo daemon, com o par parado

`pair mode <par> <modo>` envia `SwitchMode {pair, mode, dry_run}` ao daemon. O daemon:

1. confere as pré-condições;
2. para a tarefa do par (no sob demanda, isso desmonta);
3. roda a conversão do núcleo;
4. grava `mode` no `config.toml`;
5. inicia o par no modo novo.

Sem daemon rodando, a CLI faz a mesma sequência no próprio processo. A simulação (`--dry-run`)
devolve a estimativa em JSON e não altera nada.

- *Alternativa: só trocar `mode` no `config.toml` e deixar a recarga cuidar disso.* Foi descartada
  porque a conversão tem de acontecer entre parar e iniciar, e uma recarga não tem esse ponto.

### 2. Pré-condições conferidas a partir do estado, não do status

- **Sob demanda:** diário vazio (sem envios nem exclusões retidas).
- **Espelho:** o daemon roda um ciclo completo (`sync_once`) antes de converter. O ciclo precisa
  terminar com plano vazio, sem exclusões retidas e sem falhas registradas.

Qualquer pendência devolve o motivo, sem alterar nada.

### 3. Espelho para sob demanda: arquivos da `base` viram cache

Com o par parado:

1. Grava `kv.converting = "to-on-demand"`.
2. Habilita as tabelas `od_*` com a raiz conhecida.
3. Para cada entrada de arquivo na `base`:
   - se o arquivo local ainda tem o tamanho e o mtime registrados, ele é renomeado para
     `cache/<ino>`, com `ino = ino_for_remote(remote_id)` e entrada de cache limpa (revisão e hash
     da `base`);
   - atalhos de documentos nativos (`.gdoc`…) são apagados, porque o sob demanda os gera sozinho.
4. O que sobrar na pasta (arquivos ignorados pelo espelho, como `*.tmp` e `.~lock*`) vai para
   `~/.local/state/omarchy-drive/sobras/<par>/<data>/`, nunca é apagado, e o caminho é informado.
5. Remove as pastas vazias, limpa a `base` e apaga `kv.converting`.

Se o `rename` falhar com `EXDEV` (pasta em outro sistema de arquivos), o arquivo é copiado,
conferido pelo hash e só então apagado da origem.

### 4. Sob demanda para espelho: cache vira arquivo sincronizado, com `base` preenchida

1. Calcula o que falta baixar: a soma dos arquivos da visão (sem nativos, respeitando `include`)
   que não estão em cache com o conteúdo atual.
2. Confere o espaço livre na pasta do par (`statvfs`) e recusa se ele for menor que o necessário
   mais 10%.
3. Com o par parado, grava `kv.converting = "to-mirror"`.
4. Para cada entrada limpa do cache cujo inode está na visão:
   - cria as pastas e renomeia o arquivo para o caminho da visão;
   - aplica o mtime remoto;
   - grava a `base` (`remote_id`, revisão, hash, tamanho, mtime e inode locais).
5. Apaga as tabelas `od_*`, a pasta de cache e `kv.converting`.

O primeiro ciclo do espelho vê esses arquivos em dia (base igual ao local e ao remoto) e baixa só o
resto. Entradas com edição pendente não existem, por causa da pré-condição.

### 5. Conversão retomável

Na partida de um par, `kv.converting` presente significa que a conversão foi interrompida. Ela é
refeita antes de montar ou sincronizar. Os dois sentidos são idempotentes: arquivos já movidos não
estão mais na origem, e a origem é relida a cada passo.

### 6. Estado de disponibilidade calculado no núcleo

`ondemand::availability` calcula o estado de um nó a partir da visão, do cache, dos fixados e do
diário, com esta precedência:

1. `syncing`: cache sujo ou operação no diário;
2. `pinned`: o nó ou um ancestral está fixado;
3. `offline`: cópia em cache em dia;
4. `cloud`: nenhum dos anteriores.

O resultado é usado pelo `ls`, pelo painel (via `ls --json`) e pelo `getxattr`, então não há duas
lógicas diferentes.

### 7. "Liberar espaço" respeita arquivos abertos

`OnDemandPair::free(ino)`:

1. desafixa o item e os fixados abaixo dele;
2. para cada arquivo abaixo:
   - limpo e fechado: sai do cache;
   - aberto: é marcado para sair quando o último descritor fechar (`ContentCache::closed` confere a
     marca);
   - sujo: fica.

"Sempre manter offline" é o `set_pinned` mais um aviso ao laço do par, que baixa na hora (o mesmo
sinal `journal_changed` já usado hoje).

### 8. Requisições novas no socket, com JSON na mensagem

São três requisições novas:

- `ListDir {path, limit}`: resposta com `message` = JSON `{pair, path, total, items: [{name, dir,
  size, state}]}`, até `limit` itens (500), ordenados por nome;
- `Availability {path, action: pin|unpin|free}`;
- `SetCacheLimit {pair, bytes}`.

O `Supervisor` guarda, para cada par sob demanda montado, um `Arc<OnDemandPair>`, publicado pela
tarefa do par num `watch` ao montar. A CLI resolve o caminho absoluto até o par e o caminho
relativo. Sem daemon, `ls` e `pin` leem o estado direto, como hoje, e `free` também funciona
direto. Sem daemon não há arquivos abertos a respeitar.

### 9. Limite do cache sem remontar

`OnDemandPair.cache_limit` vira `AtomicU64`. O `SetCacheLimit` grava no `config.toml` e atualiza o
valor em memória. A recarga parcial deixa de considerar mudança em `cache_max_bytes` de um par sob
demanda como motivo para reiniciá-lo: compara os pares sem esse campo e só aplica o limite novo.

### 10. Atributo estendido somente leitura

O FUSE implementa os quatro callbacks de atributos estendidos:

- `getxattr("user.omarchy-drive.state")`: devolve o estado calculado (Decisão 6);
- `listxattr`: anuncia esse nome;
- `setxattr`/`removexattr` desse nome: `EPERM`;
- outros nomes: `ENODATA` na leitura e `ENOTSUP` na escrita.

Ferramentas como `cp -a` não tentam copiar o atributo de volta, porque o espaço `user.` só é
replicado quando o destino aceita, e a montagem recusa.

### 11. Painel dividido em componentes

O `Panel.qml` fica com o cabeçalho e a navegação entre duas telas, "Pares" e "Arquivos". O resto
vira componentes no mesmo diretório:

- `PairCard.qml`: modo, conta, estado, barra de cache, ações;
- `PairSettings.qml`: modo, limite, liberar, manter tudo, remover, com confirmações inline;
- `FileBrowser.qml`: caminho clicável, lista com ícone de estado, tamanho e ação por item;
- `AccountRow.qml`: conta, "Adicionar pasta" com escolha de modo, desconectar;
- `CliCall.qml`: `Process` + `StdioCollector`, devolvendo stdout e o código de saída.

O `Model.js` ganha a validação da saída do `ls --json` e do `pair mode --dry-run --json`, que são
tratadas como dado não confiável, como o `status.json`. O `install.sh` passa a copiar `*.qml`.

Os ícones de estado usam a fonte Nerd que o painel já usa: nuvem (na nuvem), check em círculo
(offline), alfinete (sempre offline) e seta para cima (enviando). Ao voltar de uma ação, o
navegador relê a pasta.

## Risks / Trade-offs

- [Conversão espelho → sob demanda com arquivos editados fora do daemon no meio] → O par está
  parado durante a conversão. Um arquivo com tamanho ou mtime diferente da `base` não vai para o
  cache como limpo: vai para `sobras/`, e a troca termina com aviso para revisar.
- [Disco cheio no meio da troca para espelho] → A estimativa é conferida antes, com 10% de folga.
  Se mesmo assim faltar espaço durante os downloads do espelho, vale o comportamento atual do
  espelho (falha por arquivo, com nova tentativa depois); os arquivos já movidos estão seguros.
- [Painel com pasta de 30 mil itens] → O `ls` limita a 500 itens com o total, e o painel avisa
  quantos ficaram de fora.
- [CLI sem daemon liberando um arquivo aberto] → Sem daemon não há montagem, então não há arquivo
  aberto pela montagem.
- [Troca durante a primeira listagem] → As pré-condições exigem a passada sem erro, e a listagem
  em andamento conta como pendência ("listando o drive").

## Migration Plan

- Nenhuma migração de dados. As tabelas e campos novos são criados sob demanda, e `kv.converting`
  só existe durante uma troca.
- O `install.sh` copia os componentes QML novos. Depois de instalar, o painel novo aparece com
  `omarchy-restart-shell` (cache do Quickshell).
- Rollback: trocar de volta o modo. O código antigo ignora `kv.converting`, então reverter o binário
  no meio de uma troca exige terminar a troca antes.

## Open Questions

- Valores oferecidos no seletor de limite do cache (5, 10, 20, 50 GB e "personalizado" pela CLI).
  Ajustável sem mudar specs nem tarefas.
