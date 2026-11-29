# on-demand-writeback Specification

## Purpose

Define como as alterações feitas dentro da montagem de um par sob demanda (criar, editar, renomear, mover e apagar) chegam ao provedor, mantendo as mesmas garantias de segurança do modo espelho.

## Requirements

### Requirement: Envio de edições
Um arquivo criado ou editado na montagem SHALL ser enviado ao provedor depois de fechado e de ficar pelo menos 2 segundos sem nova escrita. Depois do envio, o hash remoto MUST ser conferido com o conteúdo local. Enquanto o envio não termina, a montagem MUST mostrar a versão local.

#### Scenario: Salvar um documento
- **WHEN** o usuário edita e salva um arquivo de texto na montagem e fecha o editor
- **THEN** em poucos segundos a nova versão está no provedor com o mesmo hash, e o status do par volta a ter zero envios pendentes

#### Scenario: Gravação contínua
- **WHEN** um programa grava num arquivo aberto por vários minutos
- **THEN** nenhum envio parcial acontece enquanto o arquivo estiver aberto para escrita

### Requirement: Criação de pastas e arquivos
Pastas e arquivos novos criados na montagem SHALL aparecer imediatamente na montagem e ser criados no provedor. Nomes que o provedor não aceita MUST ser recusados no ato da criação, com erro, em vez de ficar só no local.

#### Scenario: Nova pasta
- **WHEN** o usuário cria a pasta `Notas/2026` na montagem
- **THEN** a pasta existe no provedor depois do envio

#### Scenario: Nome recusado
- **WHEN** o usuário tenta criar `relatório: final.txt` num par do OneDrive
- **THEN** a criação falha com erro de nome inválido e nada é criado nem fica pendente

### Requirement: Rename e move sem retransferência
Renames e moves dentro da montagem SHALL ser aplicados no provedor como rename ou move do mesmo item, sem enviar o conteúdo de novo, e o conteúdo em cache MUST acompanhar o item.

#### Scenario: Mover pasta grande
- **WHEN** o usuário move uma pasta com 2 GB de arquivos para outra pasta da montagem
- **THEN** o provedor recebe um único move, nenhum conteúdo é enviado e os arquivos em cache continuam em cache

### Requirement: Exclusão para a lixeira
Arquivos e pastas apagados na montagem SHALL ir para a lixeira do provedor e MUST NOT ser apagados definitivamente.

#### Scenario: Apagar um arquivo
- **WHEN** o usuário apaga um arquivo na montagem
- **THEN** o item some da montagem e aparece na lixeira do provedor, de onde pode ser restaurado

### Requirement: Exclusões em massa retidas
Quando, em um intervalo curto, as exclusões feitas na montagem passarem de `max_deletes_without_confirm`, o sistema SHALL reter as exclusões remotas até o usuário confirmar. Enquanto isso, os itens MUST continuar ausentes da montagem e o status MUST mostrar a quantidade retida.

#### Scenario: Apagar pasta com muitos arquivos
- **WHEN** o usuário apaga na montagem uma pasta com 300 arquivos, com o limite em 50
- **THEN** nada vai para a lixeira do provedor até `omarchy-drive confirm <par>`, e o status mostra 300 exclusões retidas

#### Scenario: Desfazer antes de confirmar
- **WHEN** o usuário restaura pela CLI as exclusões retidas em vez de confirmar
- **THEN** os itens voltam a aparecer na montagem e nada é apagado no provedor

### Requirement: Conflito mantém as duas versões
Se um arquivo foi editado na montagem e também no remoto desde a última versão conhecida, o sistema SHALL manter as duas: a versão remota fica com o nome original e a local é enviada como `arquivo (conflito <host> <data>).ext`, nos dois lados. Editado de um lado e apagado do outro, a edição MUST vencer.

#### Scenario: Edição simultânea
- **WHEN** o usuário edita `plano.md` na montagem enquanto outra pessoa edita o mesmo arquivo no provedor
- **THEN** existem `plano.md` com a versão remota e `plano (conflito <host> <data>).md` com a versão local, na montagem e no provedor

#### Scenario: Editado localmente e apagado no remoto
- **WHEN** um arquivo com edição pendente na montagem é apagado no remoto
- **THEN** a versão editada é enviada de novo ao provedor e continua na montagem

### Requirement: Fila persistente de envios
Edições, criações, renames e exclusões ainda não aplicados no provedor SHALL sobreviver a falta de rede, reinício do daemon e reinício da máquina, e MUST ser aplicados na ordem em que foram feitos assim que for possível. Conteúdo com envio pendente MUST NOT ser perdido nem despejado do cache.

#### Scenario: Editar offline
- **WHEN** o usuário edita três arquivos sem rede e depois reinicia a máquina
- **THEN** ao voltar a rede, os três arquivos são enviados e o status volta a zero envios pendentes

#### Scenario: Falha repetida
- **WHEN** o envio de um arquivo falha seguidamente por um erro que não é de rede
- **THEN** o item continua na fila com novas tentativas espaçadas, o erro aparece no status do par e os demais itens da fila continuam sendo enviados

### Requirement: Par somente download
Num par sob demanda com `download_only`, a montagem SHALL ser somente leitura. Tentativas de criar, editar, renomear ou apagar MUST falhar com erro de sistema de arquivos somente leitura.

#### Scenario: Editar em par somente download
- **WHEN** o usuário tenta salvar um arquivo num par sob demanda com `download_only`
- **THEN** a gravação falha com erro de somente leitura e nada muda no provedor
