---
change: versoes-e-links-por-arquivo
---

# Revisão elephant-goldfish

## Rodada 1 · 2026-11-29

Três lentes (intenção, lacunas e riscos, executabilidade) e 24 perguntas, consolidadas abaixo
(duplicadas unidas, com a severidade mais alta).

- [x] **[bloqueante]** (design.md §7, tasks.md 1.4, onedrive-sync) A premissa de que a sessão de upload com `fileSystemInfo` gera uma única versão não está comprovada, não tem plano B, conflita com o `PATCH` de correção, ignora o arquivo de 0 byte e a conta de requisições não fecha.
  - Elephant: o `PATCH` de data sai de vez. Se o servidor não aplicar a data, fica a data do envio, porque o sync compara por hash. Arquivos vazios continuam no `PUT` (a sessão não aceita bloco vazio). A tarefa 1.4 começa conferindo a premissa com envios reais antes de mexer no código, e o design traz o plano B (`PUT` sem `PATCH`). A conta foi corrigida: 2 requisições contra 2, e 1 para vazio. Artefatos atualizados: `design.md` §7, `specs/onedrive-sync` (requisito absoluto e cenário de arquivo vazio), `tasks.md` 1.4 e `proposal.md`.
- [x] **[bloqueante]** (design.md §2/§4, file-versions) Concorrência entre a CLI e o daemon no mesmo estado, e corrida entre `pending=false` e uma edição logo depois (a restauração poderia atropelar a edição).
  - Elephant: com o daemon rodando, as operações viram requisições no socket executadas pela tarefa do par entre as passadas, o que serializa com os ciclos. Sem daemon, a CLI faz tudo sozinha. Artefatos atualizados: `design.md` §4, `specs/file-versions` (requisito "Versões na CLI e no painel") e `tasks.md` 3.1, com teste de que a restauração não roda no meio de uma passada.
- [x] **[importante]** (design.md §1/§4) Restaurar pode atropelar uma edição feita em outra máquina entre a conferência e o envio.
  - Elephant: a restauração recebe o id da versão atual listada e o executor relê as versões antes de restaurar, recusando se a atual mudou. Sobra a janela de segundos já aceita no sync. Artefatos atualizados: `design.md` §4, `specs/file-versions` (cenário "Remoto mudou desde a listagem") e `tasks.md` 2.3 e 3.2 (`--expect-current`).
- [x] **[importante]** (design.md §2) `pending` só por tamanho e mtime deixa passar uma edição que preserva a data; o arquivo em escrita não era considerado.
  - Elephant: no espelho, a pendência agora é conferida pelo hash do conteúdo contra a base, e um arquivo modificado há menos de 2 s conta como pendente. Artefatos atualizados: `design.md` §2, `specs/file-versions` (cenário de edição com a mesma data) e `tasks.md` 2.1.
- [x] **[importante]** (design.md §1/§4) Tokens: dois processos renovando o mesmo token e o chaveiro bloqueado.
  - Elephant: com o daemon rodando, só ele usa o token (o Graph rotaciona o refresh token). Com o chaveiro bloqueado, as operações falham com mensagem, sem pedir senha. Artefatos atualizados: `design.md` §4, `specs/file-versions` e `tasks.md` 3.1.
- [x] **[importante]** (design.md §1, file-versions) Formato do identificador da versão, versão inexistente, restaurar a atual e repasse seguro pelo painel.
  - Elephant: é o id opaco do provedor, validado (até 200 caracteres de `[A-Za-z0-9._=!-]`), exposto no JSON e repassado como argumento pelo `CliCall`, sem shell. Inexistente e atual são recusados. Artefatos atualizados: `design.md` §1, `specs/file-versions` (requisito "Restaurar") e `tasks.md` 1.1 e 4.1.
- [x] **[importante]** (design.md §1 Drive) Falhas da restauração no Drive (revisão descartada, queda, disco cheio, temporário órfão) e preservação do histórico.
  - Elephant: o temporário fica em `state/tmp`, o md5 e o espaço livre são conferidos, e em qualquer falha o temporário é apagado e o remoto não muda (o upload é atômico). O reenvio cria uma revisão e não apaga as anteriores. Artefatos atualizados: `design.md` §1, `specs/file-versions` (cenário "Falha no meio") e `tasks.md` 1.1 e 1.2 (falha injetada).
- [x] **[importante]** (design.md §2) De onde vem "nativo" e "pasta" no espelho e no sob demanda.
  - Elephant: dos campos `native` e `is_dir` do item salvo em `remote` (espelho) e do nó da visão (sob demanda). O `.gdoc` local aponta pela base para o item nativo e é recusado. Artefatos atualizados: `design.md` §2 e `tasks.md` 2.1.
- [x] **[importante]** (INTENT, design.md §4, file-versions) Restaurar no modo sob demanda não tinha cenário nem teste (arquivo em cache, fixado, só na nuvem).
  - Elephant: cenário novo "Restaurar no sob demanda": a cópia em cache é invalidada, o fixado é baixado de novo e o que está só na nuvem não tem nada local. Artefatos atualizados: `specs/file-versions`, `design.md` §4 e `tasks.md` 2.3.
- [x] **[importante]** (design.md §3) A listagem do espelho pela árvore remota mostraria `offline` mentiroso, itens não baixados, itens ignorados e o par antes da primeira sincronização.
  - Elephant: no espelho, a lista vem da pasta local, sem os ignorados, com os estados `synced` e `syncing`, a mesma ordem e o limite de 500. Um par novo mostra os arquivos como `syncing`. Artefatos atualizados: `design.md` §3, `specs/drive-panel` e `tasks.md` 2.2 e 4.1.
- [x] **[importante]** (design.md §6, file-links) O `wl-copy` disparado pelo painel: herança de `WAYLAND_DISPLAY`, processo em segundo plano prendendo a saída e o fallback no painel.
  - Elephant: a CLI herda a sessão do Quickshell. O `wl-copy` roda com a saída em `/dev/null`, limite de 5 s e código 3 sem cópia, e o painel então mostra o link na linha. Artefatos atualizados: `design.md` §6, `specs/file-links` (requisito com o limite e cenário "Cópia indisponível") e `tasks.md` 3.3 e 4.2 (conferência com `wl-paste` também pelo painel).
- [x] **[menor]** (design.md §5) Caminhos no `save-version`: symlink, `..`, caminho relativo, destino já existente e fuso do nome.
  - Elephant: o destino é canônico antes da conferência, um destino existente é recusado (nada é sobrescrito) e a data usa o fuso local. Artefatos atualizados: `design.md` §5, `specs/file-versions` (cenários de link simbólico e de destino existente) e `tasks.md` 2.3.
- [x] **[menor]** (drive-panel, design.md §8) Faltavam cenários de painel para lista só com a atual, erro de rede e limite de 100.
  - Elephant: entraram os cenários "Só a versão atual" e "Erro ao listar no painel", o limite de 100 foi para o requisito e o painel ganhou um requisito próprio de ações de versões e link. Artefatos atualizados: `specs/file-versions` e `specs/drive-panel`.
- [x] **[menor]** (tasks.md 5.1) Como é a validação real, com qual conta e se ela é pré-requisito para arquivar.
  - Elephant: pastas de teste descartáveis nas contas do próprio usuário, conferidas com `curl` nas APIs, como nas changes anteriores. A change só é arquivada com a 5.1 concluída. Artefatos atualizados: `INTENT.md` (premissa) e `tasks.md` 5.1.
- [x] **[menor]** (design.md §3) O campo `mode` no `ls --json` pode quebrar um widget antigo.
  - Elephant: não procede. O `ls --json` só é usado pelo widget novo; o `status.json`, que widgets antigos leem, não muda. Registrado em `design.md` §3.
- [x] **[menor]** (INTENT vs. proposal) Escopo extra (autor, `--json`, limite, capacidade `file-links`).
  - Elephant: não procede como excesso. O autor é opcional e barato, o `--json` é o contrato do painel e o link é pedido no INTENT. Nada mudou.

## Rodada 2 · 2026-11-29

Um goldfish de verificação confirmou as respostas da rodada 1 e trouxe sete pontos remanescentes.

- [x] **[importante]** (design.md §4) A janela local entre a conferência de `pending` e o conteúdo restaurado chegar não estava definida.
  - Elephant: uma edição local nesse intervalo vira conflito pelas regras atuais, e as duas versões ficam. Artefatos atualizados: `design.md` §4 (casos de borda), `specs/file-versions` (cenário "Edição local logo depois da restauração") e `tasks.md` 2.3.
- [x] **[importante]** (design.md §4, tasks.md 3.1) Requisição "entre passadas" com uma passada longa em andamento: não havia limite de espera nem o que o painel mostra.
  - Elephant: a espera máxima é de 60 s na fila do par, depois "par ocupado; tente de novo", e o painel mostra "aguardando o par". Artefatos atualizados: `design.md` §4 e `tasks.md` 3.1, com teste.
- [x] **[importante]** (design.md §4) Contrato do `restore` sem `--expect-current`.
  - Elephant: a CLI usa a versão atual lida na hora como referência e avisa disso; o painel sempre passa a versão da lista vista pelo usuário. Artefatos atualizados: `design.md` §4 e `tasks.md` 3.2.
- [x] **[importante]** (onedrive-sync, tasks.md 1.4) "Um envio, uma versão" cobria só 2 KB e 0 byte, sem arquivos grandes nem substituição.
  - Elephant: a conferência da premissa e a verificação real passam a ter quatro casos (novo de 2 KB, substituição de 2 KB, substituição de 6 MB, vazio), com cenário de substituição grande no spec. Artefatos atualizados: `design.md` §7, `specs/onedrive-sync` e `tasks.md` 1.4.
- [x] **[importante]** (design.md §2) Arquivo renomeado ou movido ainda não propagado.
  - Elephant: no sob demanda, resolve pelo id (é o mesmo item); no espelho, é "ainda sendo enviado" até o rename subir. Artefatos atualizados: `design.md` §2 e `tasks.md` 2.1.
- [x] **[menor]** (design.md §5) `save-version` sem hash (Graph) não detectava download truncado.
  - Elephant: sem hash, a conferência é pelo tamanho informado na versão. Artefatos atualizados: `design.md` §5 e `tasks.md` 2.3.
- [x] **[menor]** (drive-panel, design.md §3) O que a lista do espelho mostra para arquivos só no remoto ou com exclusão retida.
  - Elephant: a lista reflete o disco; um arquivo só no remoto aparece depois de baixado, e os com exclusão retida já saíram do disco. Artefatos atualizados: `design.md` §3 e `specs/drive-panel`.
