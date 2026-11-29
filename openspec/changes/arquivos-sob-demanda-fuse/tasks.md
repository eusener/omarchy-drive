# Tasks

## 1. Modo do par e configuração

- [x] 1.1 Adicionar `SyncPair.mode` (`mirror` | `on-demand`, padrão `mirror`) e `Settings.cache_max_bytes` (padrão 10 GiB, com override por par) em `core/src/config.rs`; verificar com teste que carrega um `config.toml` antigo sem o campo e confere `mirror`
- [x] 1.2 Implementar `pair add --on-demand`, recusando pasta local com conteúdo e criando a pasta se não existir; verificar com teste de CLI (pasta vazia aceita, pasta com arquivo recusada sem gravar config)
- [x] 1.3 Documentar o modo no README (seção Uso, com `--on-demand`, e uma seção curta "Arquivos sob demanda"); verificar rodando os comandos documentados

## 2. Núcleo: árvore remota compartilhada e visão

- [x] 2.1 Extrair `refresh_remote` e a gestão de cursor do `PairEngine` para um componente compartilhado, usado pelo motor espelho; verificar que todos os testes atuais de `core/tests/engine.rs` passam sem mudança
- [x] 2.2 Criar as tabelas `inode`, `cache` e `ops` em `state.rs` (só nos pares sob demanda, com `IF NOT EXISTS`) e as funções de acesso; verificar com testes unitários de inode estável entre aberturas do banco e troca de `pending_key` por `remote_id` mantendo o `ino`
- [x] 2.3 Implementar `core::ondemand::view` (árvore remota + diário: lookup, readdir, getattr), puro; verificar com testes de criação, rename, move e exclusão pendentes refletidos na visão, e de documento nativo virando `.gdoc` com o tamanho do JSON

## 3. Núcleo: cache e hidratação

- [x] 3.1 Implementar a hidratação de voo único reaproveitando o download do motor (temporário, hash, rename) e o conteúdo gerado localmente para nativos; verificar com teste no `MemProvider` em que duas aberturas simultâneas geram um único `download()`, e com teste de hash divergente que não deixa nada no cache
- [x] 3.2 Implementar o despejo LRU respeitando `pinned`, `dirty` e abertos, com aviso de cache acima do limite; verificar com testes de despejo por ordem de acesso e de "só sobram itens protegidos"
- [x] 3.3 Implementar fixar/desafixar (arquivo e pasta, incluindo itens novos em pasta fixada) e invalidação por revisão remota nova; verificar com testes em que um arquivo novo numa pasta fixada é baixado e uma revisão remota nova invalida a cópia limpa

## 4. Núcleo: diário e envio

- [x] 4.1 Implementar o diário com compactação (gravações repetidas, criar+apagar, renames seguidos, padrão temporário+rename de editores); verificar com testes da compactação, incluindo a sequência do LibreOffice preservando o id remoto
- [x] 4.2 Implementar o worker: ordem por item, paralelismo por `parallel_transfers`, espera de rede e recuo com `record_failure`/`retry_due`; verificar com testes no `MemProvider` de três edições offline aplicadas na ordem ao voltar a rede, e de um item com falha permanente que não trava os demais
- [x] 4.3 Implementar a conferência de conflito antes do `Upload` (revisão diferente vira `conflict_name`; remoto apagado vira item novo); verificar com testes de edição dupla (as duas versões nos dois lados) e de editado-local/apagado-remoto (a edição vence)
- [x] 4.4 Implementar a retenção de exclusões em massa (janela de 10 s, contagem recursiva de pastas) com `confirm` e `confirm --undo`; verificar com teste de pasta com 300 arquivos (nada vai para a lixeira até confirmar) e de `--undo` (itens voltam à visão)
- [x] 4.5 Na partida, tratar item `dirty` sem operação no diário como conflito; verificar com teste que simula a queda entre a escrita e o `release`

## 5. Sistema de arquivos FUSE

- [x] 5.1 Criar a crate `crates/fuse` com a dependência `fuser` e o esqueleto de `Filesystem` montando um diretório vazio; verificar com `cargo build --workspace` e um teste de montagem e desmontagem num diretório temporário (pulado com aviso sem `/dev/fuse`)
- [x] 5.2 Implementar lookup, getattr, readdir e statfs a partir da visão, com respostas imediatas; verificar com teste de integração que lista 5 mil itens do `MemProvider` sem nenhum `download()`
- [x] 5.3 Implementar open/read/release com hidratação assíncrona (resposta depois) e leitura do arquivo de cache; verificar com teste de integração em que um `cat` de arquivo grande não bloqueia um `ls` concorrente na mesma montagem
- [x] 5.4 Implementar create, write, flush, fsync, setattr (truncate e mtime), mkdir, rename, unlink e rmdir sobre o diário, com `validate_name` na criação e `EROFS` em `download_only`; verificar com testes de integração usando `cp`, `mv`, `rm -r`, gravação por temporário+rename e criação de `relatório: final.txt` num provedor que recusa `:`
- [x] 5.5 Implementar a recusa de hidratação para leitores em segundo plano (`ondemand_background_readers`, via `pid` da requisição); verificar com teste de integração em que um processo de nome listado recebe `EIO` num arquivo fora do cache e lê normalmente um arquivo em cache

## 6. Daemon, CLI e status

- [x] 6.1 Criar no daemon o laço do par sob demanda (montar, cursor remoto, invalidação no kernel, fixados, worker) e desmontar ao pausar ou encerrar, com `fusermount3 -uz` para montagem órfã; verificar matando o daemon com `kill -9`, reiniciando e conferindo que a pasta volta a montar sozinha
- [x] 6.2 Adicionar os comandos `pin`, `unpin`, `cache [--clear]` e `confirm --undo`, e fazer `pair remove` recusar par com diário pendente sem `--force`; verificar cada comando contra um par de teste e documentar no README
- [x] 6.3 Adicionar `mode`, `cache_used`, `cache_limit` e `pending_uploads` ao `PairStatus` como campos opcionais (exclusões retidas no `pending_deletes` existente), mantendo a `version` 2; verificar com teste de `status.rs` que um par espelho serializa igual a antes e com um `status.json` de exemplo lido pelo `Model.js`
- [x] 6.4 Mostrar no widget o modo, o uso do cache e os envios pendentes, com strings em `i18n/en.json` e `i18n/pt-BR.json`; verificar com `qmllint` e o painel com um par sob demanda nos dois idiomas
- [x] 6.5 Notificação de desktop para downloads acima de 50 MB e progresso no status; verificar abrindo um arquivo de 100 MB fora do cache

## 7. Validação real

- [x] 7.1 Num par sob demanda de teste no Google Drive, conferir: navegar sem baixar, abrir (hash), editar e salvar, rename sem retransferir, apagar para a lixeira, conflito, offline (cache legível, fila enviada ao voltar) e `.gdoc` abrindo pelo `open-url`; verificar cada item pela API do provedor e corrigir defeitos com teste de regressão
- [ ] 7.2 Repetir a bateria da 7.1 num par sob demanda do OneDrive; verificar pela API do Graph
- [ ] 7.3 Abrir a montagem no Nautilus com miniaturas ligadas e com o localsearch ativo, numa pasta com 500 imagens fora do cache; verificar que o cache não cresce e ajustar a lista padrão de leitores em segundo plano, se preciso
- [ ] 7.4 Atualizar a linha do roadmap no README para ✅ e rodar `cargo test --workspace` e `cargo clippy --workspace --all-targets -- -D warnings` limpos; verificar a saída

## Workflow follow-up

- Arquivar a change `proximos-passos-paridade` antes de arquivar esta, para que `openspec/specs/` tenha as capacidades base.
- Arquivar esta change depois da revisão e da validação real.
