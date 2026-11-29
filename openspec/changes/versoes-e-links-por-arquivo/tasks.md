# Tasks

## 1. Provedores

- [x] 1.1 Adicionar à trait `Provider` `versions`, `download_version`, `restore_version` e `web_link` (com `FileVersion`, id opaco validado, `size`/`hash` opcionais), e implementar no `MemProvider` com histórico por item e falha injetável no meio da restauração; verificar com testes de três escritas gerando três versões com a atual marcada, versão inexistente recusada (restaurar a atual é recusado no núcleo, tarefa 2.3)
- [x] 1.2 Implementar no provedor do Google Drive (revisões paginadas e invertidas, download de revisão, restaurar reenviando o conteúdo por temporário em `state/tmp` com md5 e espaço conferidos, link determinístico de arquivo e pasta); verificar com testes de mapeamento sobre JSON de exemplo da API, do link e da restauração com falha no upload que não deixa temporário
- [x] 1.3 Implementar no provedor do OneDrive (versões, conteúdo de versão, `restoreVersion`, `webUrl`); verificar com testes de contrato com fixtures gravadas do Graph
- [x] 1.4 Primeiro conferir a premissa com envios reais num arquivo de teste do OneDrive (contar versões pelo Graph depois de um envio por sessão com `fileSystemInfo`); depois fazer os envios com conteúdo passarem pela sessão (vazios pelo `PUT`) e remover o `PATCH` de data, ou aplicar o plano B do design se a sessão também gerar duas versões; verificar com testes de contrato sem `PATCH`, com o arquivo vazio, e com envios reais (novo de 2 KB, substituição de 2 KB, substituição de 6 MB e 0 byte) gerando uma única versão cada
  - Resultado (2026-11-29): premissa confirmada por `curl` e pelo par de teste `od-ver`: sessão com `fileSystemInfo` gera uma versão por envio com a data aplicada (novo 2 KB: 1; substituição 2 KB: 2 no total; substituição 6 MB: +1; vazio por `PUT`: 1). Plano B não foi necessário.

## 2. Núcleo

- [x] 2.1 Criar `core::locate::resolve` (caminho canônico, par que o contém; espelho pela `base`, pelo hash local e pela regra dos 2 s; sob demanda pela visão, pelo cache e pelo diário), com erros de fora do par, pasta, nativo e não enviado; verificar com testes nos dois modos, incluindo edição local que preserva tamanho e mtime (pendente pelo hash), arquivo novo, `.gdoc` e arquivo renomeado ainda não propagado (resolvido pelo id no sob demanda, "ainda sendo enviado" no espelho)
- [x] 2.2 Implementar a listagem de pasta dos pares espelho (pasta local sem ignorados, estados `synced`/`syncing`, pastas primeiro, limite 500, campo `mode`); verificar com testes num espelho com sync seletivo, arquivo novo, arquivo editado e par antes da primeira sincronização
- [x] 2.3 Implementar a restauração com pré-condições (somente download, pendente, versão inexistente, versão atual, atual mudou desde a listagem) e a gravação de uma versão num destino (padrão na pasta de downloads com nome em fuso local, caminho canônico, recusa dentro de pares e de destino existente, temporário e hash, ou tamanho quando não há hash); verificar com testes de cada recusa, de restaurar no espelho e no sob demanda sem conflito (cache invalidado, fixado baixado de novo), de edição local logo depois da restauração virando conflito com as duas versões e de hash divergente que não deixa arquivo

## 3. Daemon e CLI

- [x] 3.1 Acrescentar ao socket `Versions`, `Restore`, `SaveVersion` e `Link`, executados pela tarefa do par entre passadas (espera máxima de 60 s, depois "par ocupado") e seguidos de uma passada imediata depois de restaurar; repassar chaveiro bloqueado como erro sem pedir senha; verificar com testes de que uma restauração não roda no meio de uma passada e de que um par ocupado devolve erro em vez de esperar sem limite, e chamando as requisições contra o daemon real
- [x] 3.2 Implementar `versions <caminho> [--json]`, `restore <caminho> <versão> [--expect-current <versão>]` (sem a opção, usa a atual lida na hora e avisa) e `save-version <caminho> <versão> [destino]`, pelo daemon quando ele roda e direto quando não; verificar rodando os comandos num par de teste real nos dois casos
- [x] 3.3 Implementar `link <caminho> [--copy|--open]` (`wl-copy` com saída em `/dev/null`, limite de 5 s, código 3 e link impresso sem cópia) e fazer o `ls` aceitar pares espelho; verificar copiando um link e conferindo com `wl-paste`, e com `PATH` sem `wl-copy` (código 3)
- [x] 3.4 Documentar no README (Uso) os comandos de versões e links e o comportamento da data no OneDrive; verificar rodando os comandos exatamente como documentados

## 4. Painel

- [x] 4.1 Validar no `Model.js` a saída de `versions --json` (id no formato aceito, até 100 itens) e o `mode` e os estados `synced`/`syncing` do `ls`; verificar com testes no node (válido, truncado, malicioso, limite de 100)
- [ ] 4.2 Abrir o `FileBrowser` para pares espelho (ação "Arquivos" em todos os cartões, ícones de sincronizado e enviando, sem ações de cache no espelho) e acrescentar o menu "⋯" por arquivo com "Copiar link" (mostrando o link na linha no código 3) e "Abrir no navegador"; verificar com `qmllint` e no painel real copiando um link (conferido com `wl-paste`) num par espelho e num sob demanda
- [ ] 4.3 Acrescentar a lista de versões com "Restaurar" (confirmação inline, passando a versão atual listada), "Salvar cópia", o aviso de "sem versões anteriores" e as mensagens de sucesso e erro na linha; verificar no painel real restaurando e salvando uma versão de um arquivo de teste e desligando a rede para ver o erro
- [x] 4.4 Adicionar as strings novas em `i18n/pt-BR.json` e `i18n/en.json`; verificar com `jq empty` e a conferência das chaves usadas

## 5. Validação real

- [x] 5.1 Em pastas de teste descartáveis do Google Drive e do OneDrive, nos modos espelho e sob demanda: listar versões, restaurar (conteúdo local atualizado sem cópia de conflito e histórico mantido, conferidos pela API com `curl`), recusa com edição pendente e com remoto alterado, salvar uma versão antiga e copiar e abrir o link; a change só é arquivada com esta tarefa concluída
  - Resultado (2026-11-29): roteiro rodado nos pares de teste `gd-ver` (Drive, espelho), `gd-ver-od` (Drive, sob demanda), `od-ver` (OneDrive, espelho) e `od-ver-od` (OneDrive, sob demanda), todos ok: versões listadas, cópia antiga salva e conferida, recusa com edição em andamento e com remoto alterado por `curl`, restauração com o conteúdo local de volta, histórico conferido pela API e sem cópia de conflito, link copiado (conferido com `wl-paste`) e aberto. A validação revelou e corrigiu dois problemas: a fila do par não era atendida enquanto o disco assentava (a edição subia antes da conferência) e o conflito falso no sob demanda do Drive quando a `version` sobe sozinha depois do envio.
- [ ] 5.2 Rodar `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `qmllint`, os testes do `Model.js` e atualizar o roadmap; verificar a saída

## Workflow follow-up

- Arquivar a change depois da validação real (tarefa 5.1).
