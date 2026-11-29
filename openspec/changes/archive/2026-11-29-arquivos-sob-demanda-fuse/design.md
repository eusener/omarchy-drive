# Design

## Context

Para o porquê, ver proposal.md. O código atual que condiciona o desenho:

- **Motor** (`core/src/engine.rs`): o `PairEngine` faz tudo num ciclo. Aplica o cursor remoto à
  tabela `remote` do SQLite (`refresh_remote`), varre a pasta local, planeja com uma função pura
  e executa as ações. O modo sob demanda precisa só da primeira parte, porque não existe
  "estado local" para varrer: o que está na montagem é a árvore remota mais as alterações locais
  ainda pendentes.
- **Provider** (`core/src/provider.rs`): `download(item, dest)` baixa o arquivo inteiro, e
  `upload(parent, name, src, mtime, existing_id)` não tem pré-condição de revisão (não há
  "if-match"). Os dois já conferem o hash. Não há leitura por faixas.
- **Estado** (`core/src/state.rs`): um SQLite por par com as tabelas `base`, `remote` e `kv`. O
  daemon (`app/src/daemon.rs`) roda um `pair_loop` por par com inotify, timers e comandos.
- **Ambiente**: o `fuse3` 3.18 e o `/dev/fuse` já existem no Omarchy, e `fusermount3` é setuid.
  O daemon roda como serviço systemd do usuário, sem root.

## Goals / Non-Goals

**Goals:**
- Reaproveitar provedores, árvore remota, cursor, conferência de hash, lixeira e `validate_name`
  sem duplicar lógica.
- Concentrar as decisões (visão, fila, conflito, despejo) em código puro de `core`, testável
  com o `MemProvider` e sem `/dev/fuse`, como já é feito com o planejador.
- Nunca bloquear o sistema de arquivos inteiro enquanto um download acontece.

**Non-Goals:**
- Leitura por faixas e streaming de vídeo sem baixar o arquivo inteiro.
- Permissões POSIX reais, links simbólicos, hard links e atributos estendidos persistidos no
  provedor. A montagem expõe só arquivos e pastas, com donos e modos fixos.
- Acesso por outros usuários (`allow_other`).

## Decisions

### 1. Crate `fuser`, com respostas assíncronas

O FUSE fica numa crate nova, `crates/fuse`, sobre a `fuser`, que monta via `fusermount3` e é a
implementação mais usada em Rust. As chamadas do kernel chegam numa thread da `fuser`, e cada
`Reply*` é `Send`. Operações que dependem de rede ou de disco lento (open de arquivo fora do
cache, flush/fsync, mkdir) viram uma tarefa no runtime tokio, que responde quando termina. As
consultas de metadados (lookup, getattr, readdir) respondem na hora a partir do índice em
memória.

- *Alternativa: a crate `fuse3` (assíncrona nativa).* Ela encaixa melhor no tokio, mas é menos
  usada e tem histórico de API instável. Com o padrão de responder depois, a `fuser` já evita
  bloquear.
- *Alternativa: `block_on` dentro do callback.* Foi descartada porque, com a sessão de uma
  thread, um download de 1 GB congelaria toda a montagem, inclusive o `ls`.

### 2. A visão é a árvore remota mais um diário de operações pendentes

A montagem mostra `visão = árvore remota (SQLite) + diário`. O diário é a fila de operações
locais ainda não aplicadas no provedor. Um módulo puro em `core` (`ondemand::view`) responde
"o que existe neste caminho" aplicando as operações pendentes por cima da árvore. Por exemplo:
um arquivo criado aparece, um arquivo apagado some, e um rename mostra o nome novo. Quando uma
operação é confirmada pelo provedor, ela sai do diário e a árvore remota passa a refletir o
mesmo estado, então a visão não pisca.

- *Alternativa: um espelho de metadados local separado, reconciliado com o planejador.* Isso
  duplicaria o modelo de três estados e reabriria todos os casos de borda do planejador para um
  modo em que o "local" é sempre derivado.

### 3. Inodes estáveis numa tabela

A tabela `inode(ino INTEGER PRIMARY KEY, remote_id TEXT UNIQUE, pending_key TEXT UNIQUE)` dá a
cada item um número que não muda entre reinícios. Um item criado localmente recebe um
`pending_key`, que é trocado pelo `remote_id` quando o provedor confirma a criação, sem mudar o
`ino`. Rename e move preservam o `ino`, porque o `remote_id` é o mesmo.

### 4. Cache de conteúdo no diretório de estado

O conteúdo fica em `~/.local/state/omarchy-drive/<par>/cache/<ino>`, com a tabela
`cache(ino, rev, hash, size, last_access, pinned, dirty)`. O cache fica no diretório de estado,
e não em `~/.cache`, porque um arquivo com edição pendente é a única cópia daquela versão e não
pode ser apagado por limpadores de cache. A hidratação usa o mesmo caminho de download do motor
(arquivo temporário, conferência de hash, rename atômico) e é de voo único: várias aberturas
simultâneas do mesmo arquivo esperam o mesmo download. O despejo LRU roda depois de cada
hidratação e ignora itens `pinned`, `dirty` ou com descritor aberto. O limite padrão
(`settings.cache_max_bytes`) é de 10 GiB, configurável por par.

### 5. Escrita direto no arquivo de cache, com revisão-base registrada

Abrir para escrita garante o conteúdo no cache. A exceção é `O_TRUNC` ou arquivo novo, que não
precisa baixar nada. A escrita vai direto no arquivo de cache, que passa a `dirty`, e a revisão
remota em que a edição se baseou fica registrada. Quando o último descritor de escrita fecha,
entra no diário uma operação `Upload{ino, base_rev}`. O envio só começa depois de 2 s sem nova
escrita, a mesma regra do modo espelho, o que também cobre editores que salvam várias vezes
seguidas.

### 6. Diário persistente, com compactação e ordem por item

A tabela `ops(seq, ino, kind, args, base_rev, attempts, next_try, held, last_error)` guarda o
diário. Um worker aplica as operações em ordem de `seq`, uma por item de cada vez, com
paralelismo entre itens limitado por `parallel_transfers`. Antes de enfileirar, o módulo puro
compacta o diário. Por exemplo: várias gravações viram um só `Upload`; criar e depois apagar
antes do envio cancela as duas; e renames seguidos viram um só. Erros de rede deixam a operação
esperando a rede voltar. Os demais erros usam o recuo que já existe (`record_failure` /
`retry_due`) e vão para o status.

### 7. Conflito conferido logo antes do envio

Como o `upload` não tem pré-condição, o worker faz `refresh_remote` imediatamente antes de cada
`Upload` e compara a revisão remota atual com `base_rev`. Se forem iguais, envia com
`existing_id`. Se forem diferentes, renomeia o item na visão para
`conflict_name(nome)` (a mesma função do modo espelho), envia esse conteúdo como item novo e
invalida o cache do original, que volta a mostrar a versão remota. Se o remoto foi apagado, o
conteúdo é enviado como item novo, porque a edição vence. Sobra uma janela de corrida de
segundos entre a conferência e o envio, a mesma do modo espelho, e ela fica documentada.

### 8. Exclusões em massa: janela deslizante e retenção

Cada `Delete` enfileirado conta numa janela de 10 s. Ao passar de `max_deletes_without_confirm`,
as exclusões da janela e as seguintes ficam com `held = 1`. Na visão, os itens continuam
ausentes. `confirm <par>` libera as exclusões retidas, e `confirm <par> --undo` remove essas
operações do diário, o que faz os itens reaparecerem. Uma exclusão de pasta conta todos os
arquivos que estão abaixo dela na árvore.

### 9. Laço do par sob demanda no daemon

O `pair_loop` ganha uma variante para `mode = "on-demand"`. Ela não usa inotify nem varredura
local. O laço:

- monta a pasta;
- aplica o cursor remoto com o mesmo código de `refresh_remote`, extraído do `PairEngine` para
  um componente compartilhado;
- avisa o kernel das mudanças (`Notifier::inval_entry` / `inval_inode`);
- baixa em segundo plano as revisões novas dos itens fixados;
- roda o worker do diário.

O intervalo de consulta e o recuo são os mesmos do modo espelho. Ao pausar ou encerrar, o laço
espera o worker terminar a operação em curso e desmonta. Na partida, se `stat` da pasta
responder `ENOTCONN` (montagem órfã de uma queda), o daemon roda `fusermount3 -uz` antes de
montar.

### 10. Opções de montagem

A montagem usa `fsname=omarchy-drive:<par>`, `subtype=sshfs`, `default_permissions` e
`noatime`, com dono igual ao usuário do daemon, pastas `0755` e arquivos `0644`, e `ro` quando o
par é `download_only`. O `statfs` informa a cota do provedor, para os gerenciadores de arquivos
mostrarem o espaço livre real do drive.

O subtype `sshfs` foi uma correção da validação (tarefa 7.3). Com `subtype=omarchy-drive` o GIO
tratava a montagem como local, e o Nautilus, que gera as miniaturas no próprio processo, baixava
todas as imagens de uma pasta ao abri-la. O GIO só reconhece montagens remotas por uma lista fixa de
tipos (`fuse.sshfs`, `nfs4`, `cifs`…), sem um tipo genérico para FUSE de nuvem. Como `fuse.sshfs`, a
montagem é remota para o GIO: com miniaturas "só locais" (o padrão), o Nautilus não as gera ali. O
efeito colateral é cosmético: o `mount` mostra `type fuse.sshfs`, com a origem
`omarchy-drive:<par>`. Bloquear o processo `nautilus` foi descartado porque impediria copiar
arquivos para fora da montagem pelo próprio Nautilus.

### 11. Leitores em segundo plano

Gerar miniaturas (`gnome-thumbnail-factory`, `ffmpegthumbnailer`, `totem-video-thumbnailer`) e
indexar (`localsearch`/`tracker-miner-fs`) abriria arquivos e disparariam downloads em massa.
O FUSE recebe o `pid` de cada requisição. Um `open` de arquivo fora do cache feito por um
processo da lista `ondemand_background_readers` (com padrão embutido) responde `EACCES` sem
baixar nada. Arquivos em cache continuam legíveis para esses processos. A recusa é "permissão
negada" e não erro de E/S porque é isso que ela significa, e programas tratam melhor; na validação,
o extrator do localsearch terminou com segfault ao ler o arquivo recusado, mas ele faz o mesmo com
qualquer arquivo local ilegível (`chmod 000`), então o defeito é dele.

- *Complemento, e não alternativa: a montagem ser remota para o GIO* (Decisão 10). Só a lista de
  processos não bastou: o Nautilus 51 gera miniaturas no próprio processo, que não pode ser
  bloqueado sem impedir cópias. As duas medidas juntas cobrem miniaturas e indexadores.

### 12. Status sem trocar a versão

`PairStatus` ganha `mode`, `cache_used`, `cache_limit` e `pending_uploads`, todos com
`#[serde(default)]` e omitidos quando vazios no modo espelho. As exclusões retidas usam o
`pending_deletes` que já existe (mesma semântica do modo espelho, que o widget já mostra). A `version` continua 2,
porque os campos são aditivos e `Model.js` já trata campos desconhecidos como ausentes. O
widget mostra "sob demanda · 3,2 de 10 GB · 2 envios".

### 13. Testes em duas camadas

- **`core`**: visão, compactação do diário, decisão de conflito, despejo e janela de exclusões,
  com o `MemProvider` e sem FUSE. São esses testes que garantem os invariantes.
- **`crates/fuse/tests`**: monta de verdade num diretório temporário e roda operações de
  arquivo comuns (`std::fs`, `cp`, `mv`, `rm`). Se o `/dev/fuse` não estiver acessível, os
  testes são pulados com aviso, para o `cargo test --workspace` continuar rodando em qualquer
  ambiente.

## Risks / Trade-offs

- [Abrir um arquivo grande fora do cache bloqueia o programa até o download terminar] →
  Notificação de desktop para downloads acima de 50 MB e progresso no status. O streaming
  fica para uma change futura.
- [Corrida entre a conferência de revisão e o envio (Decisão 7)] → Janela de segundos, igual à
  do modo espelho. Se o provedor reportar a revisão nova depois, o ciclo seguinte detecta a
  divergência e gera conflito, sem perder dados.
- [Uma queda no meio de uma escrita deixa o arquivo de cache truncado] → Nenhum envio parte de
  arquivo aberto, e a operação só entra no diário depois do último `release`. Na partida, um
  item `dirty` sem operação no diário é enviado como conflito, e nunca sobrescreve o remoto
  silenciosamente.
- [Aplicativos que gravam por arquivo temporário + rename (LibreOffice, vim) geram
  criar+rename+apagar] → A compactação do diário reconhece esse padrão e o transforma em
  `Upload` do item original, preservando o id remoto e o histórico de versões no provedor.
- [A lista de leitores em segundo plano pode ficar desatualizada] → A lista é configurável, e
  há tarefa de verificação com Nautilus e localsearch reais.
- [`fusermount3 -uz` numa montagem ainda em uso por um programa aberto] → O desmonte
  preguiçoso só se completa quando o programa fecha os arquivos. O status mostra o par como
  "desmontando".

## Migration Plan

- `mode` e as tabelas novas são aditivos: configs antigas carregam como `mirror`, e as tabelas
  são criadas com `IF NOT EXISTS` só nos pares sob demanda.
- Para usar o recurso, o usuário cria um par novo com `pair add --on-demand` numa pasta vazia.
  Converter um par espelho no mesmo lugar está fora do escopo.
- Rollback: `pair remove` no par sob demanda. O daemon desmonta antes de remover. Se o diário
  tiver operações pendentes, o comando recusa e pede `--force`, avisando que as edições não
  enviadas continuarão em `cache/` para recuperação manual.

## Open Questions

- Limite padrão do cache: 10 GiB fixos ou uma fração do espaço livre do disco. Pode ser
  ajustado sem mudar specs nem tarefas.
- Incluir ou não um atalho no widget para fixar a pasta inteira do par. A CLI cobre o requisito;
  o atalho seria só conveniência.
