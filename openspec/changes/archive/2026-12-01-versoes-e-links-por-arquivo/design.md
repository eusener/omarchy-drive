# Design

## Context

Para o porquê, ver INTENT.md e proposal.md. O que o código atual oferece:

- **Trait `Provider`:** listar, baixar, enviar, mover e mandar para a lixeira; nada de versões nem
  links.
- **Google Drive:** a API v3 tem `files/{id}/revisions` (lista em ordem crescente, com `id`,
  `modifiedTime`, `size`, `md5Checksum` e `lastModifyingUser`), o download de revisão por
  `revisions/{rid}?alt=media` e nenhuma operação de restaurar. O provedor já monta URLs
  determinísticas a partir do id para os atalhos `.gdoc`.
- **OneDrive:** o Graph tem `items/{id}/versions` (mais recente primeiro, incluindo a atual),
  `versions/{vid}/content`, `versions/{vid}/restoreVersion` e `webUrl` no item.
- **Upload no OneDrive:** arquivos de até 4 MB vão por `PUT .../content` (`upload_simple`), seguido
  sempre de um `PATCH fileSystemInfo` para acertar a data. São esses dois passos que geram 2 versões.
  Os arquivos maiores já vão por sessão de upload com `fileSystemInfo` no `item`, e o `PATCH` só
  acontece se a data não bater.
- **Caminho → item remoto:**
  - no espelho: a tabela `base` liga caminho, `remote_id` e mtime local;
  - no sob demanda: a visão (`build_view`) liga caminho, inode e id, e o cache e o diário dizem se
    há alteração pendente.
- **Listagem de pasta:** existe só para o sob demanda (`availability::list_dir` sobre a visão), e a
  CLI `ls` recusa pares espelho.
- **Painel:** o `FileBrowser.qml` só abre para pares sob demanda e executa a CLI pelo `CliCall`.

## Goals / Non-Goals

**Goals:**
- Uma única forma de resolver "caminho de um par → item remoto + alteração pendente?" para os dois
  modos, usada por versões e links.
- Restaurar sem caminho especial de sincronização: o provedor passa a ter uma revisão nova, e o
  ciclo normal (espelho) ou a invalidação por hash (sob demanda) trazem o conteúdo, sem conflito.
- Nenhuma operação de versão ou link escreve no estado local; só a restauração muda o provedor.

**Non-Goals:**
- Paginar históricos longos no painel: até 100 versões, as mais recentes.
- Mostrar versões de pastas ou de documentos nativos do Google.
- Criar links de compartilhamento novos (`createLink`, permissões).

## Decisions

### 1. Quatro métodos novos na trait `Provider`

- `versions(item) -> Vec<FileVersion>`, onde `FileVersion` tem `id`, `modified_ms`, `size`,
  `hash: Option`, `author: Option` e `current: bool`, em ordem da mais recente para a mais antiga.
- `download_version(item, version_id, dest)`.
- `restore_version(item, version_id) -> RemoteItem`.

O identificador de versão é o id opaco do provedor (texto), exposto em `versions --json` e
aceito pela CLI depois de validado: até 200 caracteres de `[A-Za-z0-9._=!-]`, que cobre os ids do
Drive e do Graph. Versão inexistente devolve "versão não encontrada", e restaurar a atual devolve
"já é a versão atual". `FileVersion.size` e `hash` são opcionais (a versão atual do Drive pode vir
sem `md5`).
- `web_link(item) -> String`.

Implementação em cada provedor:

- **Drive:**
  - `versions` pagina `revisions`, inverte para a mais recente primeiro e marca a última da lista da
    API como atual.
  - `restore_version` baixa a revisão para um temporário em
    `~/.local/state/omarchy-drive/tmp/`, confere o `md5` quando a revisão o informar e envia esse
    conteúdo ao mesmo id (o upload que já existe, com `existing_id`), criando uma revisão nova. O
    histórico anterior fica (o reenvio não apaga revisões). Antes do download, confere se há espaço
    livre para o tamanho da revisão. Em qualquer falha (revisão descartada, rede, hash), o
    temporário é apagado e o arquivo remoto não muda, porque o upload do Drive é atômico.
  - `web_link` é determinístico, sem chamada: `https://drive.google.com/file/d/{id}/view` para
    arquivos e `.../drive/folders/{id}` para pastas.
- **OneDrive:**
  - `versions` lê `versions` direto, e a primeira da lista é a atual;
  - `restore_version` chama `restoreVersion` e relê o item;
  - `web_link` lê `webUrl` do item.

O `MemProvider` dos testes ganha um histórico por item: cada escrita guarda a versão anterior.

- *Alternativa: restaurar no Drive com `files.update` apontando para a revisão.* Não existe na API
  v3. Reenviar o conteúdo é o que a própria interface do Drive faz ao "restaurar".

### 2. Resolução de caminho comum aos dois modos

`core::locate::resolve(st, pair, rel) -> Located { item: RemoteItem, pending: bool }`:

- **espelho:** usa a entrada da `base` (`remote_id`) e o item salvo em `remote` (que traz `is_dir`
  e `native`, de onde saem as recusas de pasta e de documento nativo). `pending` vale verdadeiro
  quando o caminho não está na base (arquivo novo), quando o arquivo local foi modificado há menos
  de 2 s (ainda em escrita) ou quando o hash do conteúdo local difere do `hash` da base. A
  comparação é pelo conteúdo, não só por tamanho e mtime, para pegar uma edição que preservou a
  data;
- **sob demanda:** usa o nó da visão. `pending` vale verdadeiro com cache sujo ou operação no
  diário. Nó sem `remote_id` significa "ainda não enviado".

Um arquivo renomeado ou movido cuja mudança ainda não chegou ao provedor:

- **sob demanda:** o nó continua com o mesmo `remote_id` (o move está no diário), então versões e
  link resolvem pelo id, que é o mesmo item no provedor;
- **espelho:** o caminho novo ainda não está na base e cai em "ainda está sendo enviado" até o ciclo
  propagar o rename.

Pasta, nativo e não enviado devolvem erros específicos, com as mensagens do spec. O caminho
recebido é transformado em absoluto e real (`canonicalize` do que existir), e o par escolhido é o
que contém esse caminho. Fora de qualquer par, o erro é "não está num par".

### 3. Listagem de pasta também no espelho

O `ls` passa a aceitar pares espelho. No espelho, tudo está no disco, então a lista vem da pasta
local, sem os itens ignorados pelos padrões e pelo sync seletivo. Cada arquivo leva o estado:

- `synced`: está na base e o conteúdo bate (pela mesma regra de `pending` da Decisão 2, com o
  hash só calculado quando tamanho ou mtime diferem, para a lista ser rápida);
- `syncing`: arquivo novo, editado ou com revisão remota mais nova que a base.

Um arquivo que existe só no remoto, ainda não baixado, não aparece até o ciclo trazê-lo (a lista
reflete o disco). Arquivos com exclusão retida já saíram do disco e também não aparecem. Pastas são
`synced`. A ordem é a mesma do sob demanda (pastas primeiro, depois por nome, até 500),
e o JSON ganha `mode`. Par recém-criado, antes da primeira sincronização, mostra os arquivos
locais como `syncing`. O contrato do `ls --json` só é usado pelo widget novo; widgets antigos não
o chamam.

### 4. Versões e links pela CLI, direto no provedor

Com o daemon rodando, `versions`, `restore`, `save-version` e `link` viram requisições no socket
(`Versions`, `Restore`, `SaveVersion` e `Link`), executadas pela tarefa do par entre duas passadas,
com o provedor e o token do daemon. Assim, não há dois processos renovando o mesmo token (o Graph
rotaciona o refresh token) e a conferência de `pending` não corre contra um ciclo em andamento. Sem
o daemon, a CLI faz o mesmo no próprio processo, com o estado aberto direto, como o `pair add` já
faz. Com o chaveiro bloqueado, o erro do `token_store` é repassado como "chaveiro bloqueado", sem
nunca pedir senha.

A restauração recebe também o id da versão que era a atual quando o usuário listou (a CLI relê as
versões se ele não vier). Antes de restaurar, o executor relê as versões do provedor e recusa se a
atual mudou, o que protege a edição feita em outra máquina nesse meio tempo. Sobra uma janela de
segundos entre essa conferência e o envio, a mesma já aceita no sync. Depois de restaurar, o par
sincroniza na hora (a tarefa do par roda a próxima passada em seguida):

- no espelho, o ciclo vê a revisão nova e baixa;
- no sob demanda, a passada relê o remoto e o `invalidate_stale` descarta a cópia antiga, que é
  conferida pelo hash. Um arquivo fixado volta a ser baixado pela sincronização dos fixados, e um
  só na nuvem não tem nada local a atualizar.

Pré-condições do `restore`: o par não é somente download, `pending` é falso, a versão existe e não é
a atual, e a atual não mudou desde a listagem.

Casos de borda:

- **Edição local logo depois da conferência**, antes de o par baixar a versão restaurada: o ciclo
  seguinte vê os dois lados alterados e aplica as regras de conflito atuais (as duas versões
  ficam). Nada se perde; só não há como fechar essa janela sem travar o arquivo.
- **Sem `--expect-current`** (uso manual da CLI): a CLI lê as versões na hora e usa a atual dessa
  leitura como referência, avisando "sem --expect-current, a conferência usa a versão lida agora".
  O painel sempre passa a versão atual da lista que o usuário viu.
- **Par ocupado** numa passada longa (upload grande, varredura): a requisição espera na fila do par
  até 60 s. Depois disso, a CLI devolve "par ocupado; tente de novo em instantes", e o painel
  mostra "aguardando o par" enquanto o `CliCall` está em andamento. Nunca há espera sem limite.

### 5. Salvar versão fora dos pares

O destino padrão é a pasta de downloads do usuário (`directories::UserDirs::download_dir`, com
`~/Downloads` como fallback), com o nome `<base> (versão AAAA-MM-DD HH-MM).<ext>` e a data no fuso
local. O destino é resolvido para absoluto e real antes da conferência: a pasta pai passa por
`canonicalize`, e links simbólicos e `..` são resolvidos. Um destino dentro da pasta de qualquer
par é recusado, assim como um destino que já existe (nada é sobrescrito). A gravação vai para um
temporário no mesmo diretório, é conferida pelo hash quando a versão o informa (o Drive informa o
md5) ou, sem hash, pelo tamanho informado na versão (o Graph informa o tamanho nas versões), e só
então é renomeada sem substituir (`link` + `unlink`, que
falha se o destino aparecer no meio).

### 6. Área de transferência e navegador

`link --copy` executa `wl-copy` com o link na entrada padrão e com a saída padrão e a de erro
ligadas a `/dev/null`. O `wl-copy` deixa um processo filho servindo a área de transferência; se ele
herdasse a saída da CLI, o `StdioCollector` do painel esperaria para sempre. A CLI espera o
processo principal no máximo 5 s. Sem `wl-copy`, ou com falha ou estouro de tempo, a CLI imprime o
link, avisa e termina com código 3, que o painel usa para mostrar o link na linha para seleção
manual. O painel roda dentro da sessão do Quickshell, que é cliente Wayland, então a CLI disparada
por ele herda `WAYLAND_DISPLAY`. `link --open` executa `xdg-open` desacoplado; sem opção, a CLI só
imprime o link.

### 7. Uma versão por envio no OneDrive

Arquivos com conteúdo passam todos pela sessão de upload, com
`fileSystemInfo.lastModifiedDateTime` no `item`; os pequenos vão num único bloco. Arquivos vazios
continuam no `PUT` simples, porque a sessão não aceita bloco vazio. O `PATCH` de data sai por
completo, nos dois caminhos: se o servidor não aplicar a data, o arquivo fica com a data do envio.
O sync compara conteúdo por hash, então a data remota só afeta o mtime do arquivo baixado e a
exibição.

A premissa de que a sessão com `fileSystemInfo` gera uma versão só é conferida **antes** de mexer
no código, como primeiro passo da tarefa 1.4, com envios reais num arquivo de teste e a contagem de
versões pelo Graph, em quatro casos: arquivo novo de 2 KB, substituição de um existente de 2 KB,
arquivo de 6 MB (mais de um bloco) substituindo um existente e arquivo vazio. Se a sessão também
gerar duas versões, o plano B é o `PUT` simples sem `PATCH`
para todo arquivo pequeno (uma versão, com a data do envio). O resultado fica registrado na
tarefa e no README.

- *Custo:* arquivo pequeno com conteúdo passa de `PUT` + `PATCH` (2 requisições) para criar a
  sessão + enviar o bloco (2 requisições). Arquivo vazio passa de 2 para 1.

### 8. Painel: ações por arquivo e lista de versões

- O `FileBrowser` passa a abrir para qualquer par. A ação "Arquivos" aparece em todos os cartões.
- Cada linha de arquivo ganha um botão "⋯" que expande, abaixo dela, "Versões", "Copiar link" e
  "Abrir no navegador".
- "Versões" executa `versions --json` e lista data, tamanho e autor, com "Restaurar" (pede
  confirmação inline) e "Salvar cópia" em cada versão, exceto na atual.
- Depois de restaurar, a lista é relida.
- Mensagens de sucesso ("Link copiado", "Versão salva em …") e de erro aparecem na própria linha.
  Código 3 do `link --copy` mostra o link impresso para seleção manual.
- A lista de versões mostra "sem versões anteriores guardadas pelo provedor" quando só há a atual.
  O "Restaurar" passa à CLI o id da versão atual da lista, para a conferência da Decisão 4.

O `Model.js` valida a saída de `versions --json` (limite de 100 itens e campos saneados), como já
faz com o `ls`.

## Risks / Trade-offs

- [O Drive descarta revisões antigas de arquivos binários (cerca de 30 dias ou 100 revisões, salvo
  as marcadas para manter)] → O histórico mostrado é o que o provedor tem. O texto da CLI e do
  painel diz "versões guardadas pelo provedor".
- [Restaurar enquanto outra máquina edita o mesmo arquivo] → Vira uma revisão nova como qualquer
  edição. A outra máquina recebe por sync e, se editou ao mesmo tempo, as regras de conflito atuais
  mantêm as duas versões.
- [`wl-copy` ausente (outra sessão, SSH)] → A CLI imprime o link e avisa; o painel mostra o link
  para seleção manual.
- [Contas do OneDrive com versões desligadas pelo administrador] → `versions` devolve só a atual, e
  o painel diz que não há versões anteriores.

## Migration Plan

- Nenhuma migração de estado. A mudança de upload no OneDrive vale para os próximos envios.
- O widget novo aparece depois de `omarchy-restart-shell`, por causa do cache do Quickshell.
- Rollback: reverter o binário. Nenhum formato persistido muda.
