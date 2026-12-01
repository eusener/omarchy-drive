# file-versions Specification

## Purpose

Define como o usuário vê, restaura e guarda versões anteriores de um arquivo sincronizado, em qualquer modo de par e nos dois provedores, sem abrir a interface web do provedor.

## Requirements

### Requirement: Listar versões de um arquivo
Para um arquivo de um par, o sistema SHALL listar até 100 versões guardadas pelo provedor, da mais recente para a mais antiga, cada uma com o identificador do provedor, data, tamanho (quando informado) e autor (quando informado). A versão atual MUST vir marcada. Pastas, documentos nativos do Google, caminhos fora de um par e arquivos ainda não enviados MUST ser recusados com mensagem clara.

#### Scenario: Arquivo com histórico
- **WHEN** o usuário pede as versões de um arquivo editado três vezes
- **THEN** aparecem as versões com data e tamanho, a mais recente marcada como atual

#### Scenario: Documento nativo
- **WHEN** o usuário pede as versões de um `.gdoc`
- **THEN** o pedido é recusado com mensagem dizendo que o histórico desses documentos fica no Google Docs

#### Scenario: Só a versão atual
- **WHEN** o provedor guarda apenas a versão atual de um arquivo
- **THEN** a lista mostra só a atual e informa que não há versões anteriores guardadas pelo provedor

### Requirement: Restaurar uma versão
Restaurar a versão de identificador V SHALL tornar o conteúdo dela a versão atual no provedor, sem apagar as versões existentes, e a cópia local MUST passar a ter esse conteúdo sem gerar conflito. A restauração MUST ser recusada, sem alterar nada, quando: o par for somente download; o arquivo tiver alteração local não enviada (conferida pelo conteúdo, não só pela data); V for a versão atual; V não existir; ou a versão atual do provedor tiver mudado desde a listagem usada pelo usuário.

#### Scenario: Restaurar no espelho
- **WHEN** o usuário restaura a versão de ontem de um arquivo sem alterações locais num par espelho
- **THEN** o provedor passa a ter o conteúdo de ontem como versão atual, a versão anterior continua no histórico e o arquivo local é atualizado no ciclo seguinte, sem cópia de conflito

#### Scenario: Restaurar no sob demanda
- **WHEN** o usuário restaura uma versão de um arquivo em cache e sem edição pendente num par sob demanda
- **THEN** a cópia em cache deixa de valer e a próxima abertura entrega o conteúdo restaurado (um arquivo fixado é baixado de novo em segundo plano), sem cópia de conflito

#### Scenario: Edição local pendente
- **WHEN** o usuário tenta restaurar uma versão de um arquivo com edição local ainda não enviada, mesmo que a data de modificação não tenha mudado
- **THEN** a restauração é recusada com mensagem explicando que é preciso esperar o envio

#### Scenario: Edição local logo depois da restauração
- **WHEN** o usuário edita o arquivo localmente entre a restauração e o ciclo que traria o conteúdo restaurado
- **THEN** o ciclo mantém as duas versões (a local como cópia de conflito), sem perder nenhuma

#### Scenario: Remoto mudou desde a listagem
- **WHEN** outra máquina envia uma edição depois de o usuário listar as versões e antes de confirmar a restauração
- **THEN** a restauração é recusada com mensagem pedindo para listar de novo, e a edição da outra máquina continua como versão atual

#### Scenario: Falha no meio
- **WHEN** a restauração falha por erro de rede ou porque o provedor descartou a versão
- **THEN** o arquivo atual no provedor não muda, nenhum temporário fica no disco e o erro é informado

### Requirement: Salvar uma versão antiga em outro lugar
O sistema SHALL gravar o conteúdo de uma versão escolhida num caminho indicado, conferindo o hash quando o provedor o informar, sem alterar o arquivo atual nem o provedor. Sem caminho indicado, o destino MUST ser a pasta de downloads do usuário, com o nome do arquivo acrescido da data da versão no fuso local. O destino, resolvido para caminho absoluto e real (sem `..` nem links simbólicos), MUST NOT ficar dentro da pasta de um par, e um arquivo existente no destino MUST NOT ser sobrescrito.

#### Scenario: Cópia de uma versão antiga
- **WHEN** o usuário salva a versão de 10/11/2026 às 14h30 (hora local) de `plano.md` sem indicar destino
- **THEN** surge `~/Downloads/plano (versão 2026-11-10 14-30).md` com aquele conteúdo, e o `plano.md` atual não muda

#### Scenario: Destino dentro de um par
- **WHEN** o destino indicado está dentro da pasta de um par, inclusive por link simbólico
- **THEN** o pedido é recusado, porque a cópia seria sincronizada como arquivo novo

#### Scenario: Destino já existe
- **WHEN** já existe um arquivo com o nome de destino
- **THEN** o pedido é recusado sem alterar o arquivo existente

### Requirement: Versões na CLI e no painel
Listar, restaurar e salvar versões SHALL estar disponíveis na CLI, com saída em texto e em JSON (o identificador de cada versão incluso), e no navegador de arquivos do painel, nos modos espelho e sob demanda. Com o daemon rodando, as operações MUST ser executadas por ele, entre as passadas do par; sem o daemon, pela própria CLI. Com o chaveiro bloqueado, as operações MUST falhar com mensagem clara, sem pedir senha.

#### Scenario: Restaurar pelo painel
- **WHEN** o usuário abre "Versões" de um arquivo no navegador do painel e aciona "Restaurar" numa versão, confirmando
- **THEN** a versão é restaurada e a lista é relida mostrando a nova versão atual

#### Scenario: Erro ao listar no painel
- **WHEN** a lista de versões não pode ser obtida (sem rede, por exemplo)
- **THEN** o painel mostra a mensagem de erro na linha do arquivo e continua utilizável
