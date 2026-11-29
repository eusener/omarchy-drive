# file-availability Specification

## Purpose

Define o estado de disponibilidade de cada item de um par sob demanda e as ações "Sempre manter offline" e "Liberar espaço", acessíveis sem depender de um gerenciador de arquivos específico.

## Requirements

### Requirement: Estado de cada item
Cada arquivo de um par sob demanda SHALL ter um estado: `cloud` (só no provedor), `offline` (conteúdo em cache), `pinned` (fixado por ele ou por uma pasta acima, sempre no disco) ou `syncing` (alteração local ainda não enviada). Uma pasta SHALL ser `pinned` quando ela ou uma pasta acima estiver fixada, e `cloud` caso contrário.

#### Scenario: Estados numa pasta
- **WHEN** uma pasta tem um arquivo nunca aberto, um arquivo aberto antes, um arquivo dentro de uma subpasta fixada e um arquivo recém-editado
- **THEN** os estados são, respectivamente, `cloud`, `offline`, `pinned` e `syncing`

### Requirement: Sempre manter offline
A ação "Sempre manter offline" sobre um arquivo ou pasta SHALL fixar o item e baixar o que faltar dele, e o item MUST passar a `pinned`. Numa pasta, arquivos criados nela depois também ficam sempre offline.

#### Scenario: Fixar uma pasta pelo painel
- **WHEN** o usuário aciona "Sempre manter offline" na pasta `Projetos`
- **THEN** a pasta e os arquivos dela passam a `pinned`, e o que não estava em cache é baixado em segundo plano

### Requirement: Liberar espaço
A ação "Liberar espaço" sobre um arquivo ou pasta SHALL desafixar o item e tirar do cache tudo o que pode ser baixado de novo. Arquivos com alteração não enviada MUST continuar no disco, e o item continua visível na montagem.

#### Scenario: Liberar uma pasta
- **WHEN** o usuário aciona "Liberar espaço" numa pasta com 2 GB em cache e um arquivo com edição pendente
- **THEN** os arquivos sem edição passam a `cloud` e saem do cache, o arquivo editado continua `syncing` até ser enviado, e o uso do cache cai na mesma medida

#### Scenario: Arquivo aberto
- **WHEN** o usuário libera o espaço de um arquivo aberto por um programa
- **THEN** o programa continua lendo o arquivo normalmente, e o arquivo sai do cache quando for fechado

### Requirement: CLI de disponibilidade
A CLI SHALL listar uma pasta de um par sob demanda com nome, tipo, tamanho e estado de cada item, em texto ou JSON, e SHALL oferecer "Liberar espaço" (`free`) além de `pin`/`unpin`. Com o daemon rodando, essas operações MUST passar por ele.

#### Scenario: Listagem em JSON
- **WHEN** o usuário roda a listagem em JSON de `~/OneDrive/Projetos`
- **THEN** a saída é um JSON com um objeto por item, contendo nome, se é pasta, tamanho e estado

#### Scenario: Caminho fora de um par sob demanda
- **WHEN** o caminho informado não está num par sob demanda
- **THEN** o comando falha com mensagem clara e não altera nada

### Requirement: Estado legível por qualquer ferramenta
Cada item da montagem SHALL expor o estado num atributo estendido somente leitura, `user.omarchy-drive.state`, para que qualquer gerenciador de arquivos ou script possa consultá-lo. Tentativas de gravar esse atributo MUST falhar sem alterar nada.

#### Scenario: Consulta por getfattr
- **WHEN** o usuário consulta o atributo `user.omarchy-drive.state` de um arquivo em cache
- **THEN** o valor é `offline`

#### Scenario: Gravar o atributo
- **WHEN** um programa tenta gravar `user.omarchy-drive.state`
- **THEN** a gravação falha com erro de operação não permitida
