# pair-mode-switch Specification

## Purpose

Define como um par existente troca entre os modos espelho e sob demanda sem recomeçar do zero, aproveitando o conteúdo que já está no disco e sem perder alterações.

## Requirements

### Requirement: Pré-condições da troca
A troca de modo SHALL ser recusada enquanto o par tiver alterações ainda não enviadas, exclusões retidas ou um ciclo de sincronização com erro. A recusa MUST explicar o motivo e MUST NOT alterar nada.

#### Scenario: Envio pendente
- **WHEN** o usuário pede para trocar o modo de um par sob demanda com 2 envios pendentes
- **THEN** a troca é recusada com mensagem dizendo que há 2 alterações aguardando envio, e o par continua no modo atual, funcionando

#### Scenario: Espelho com mudanças locais não sincronizadas
- **WHEN** o usuário pede para trocar para sob demanda um par espelho com um arquivo local editado que ainda não subiu
- **THEN** a troca é recusada até o ciclo seguinte enviar a edição

### Requirement: Espelho para sob demanda reaproveita os arquivos
Ao trocar de espelho para sob demanda, os arquivos locais já sincronizados SHALL passar a ser o conteúdo em cache, sem novo download. A pasta local MUST ficar vazia antes da montagem, e nenhum arquivo pode ser apagado do provedor nem perdido localmente.

#### Scenario: Troca de um espelho em dia
- **WHEN** o usuário troca para sob demanda um espelho em dia com 3,6 GB na pasta
- **THEN** a pasta passa a ser a montagem, mostra os mesmos arquivos, o cache passa a ter 3,6 GB e nenhum download nem exclusão acontece no provedor

#### Scenario: Cache acima do limite depois da troca
- **WHEN** os arquivos reaproveitados passam do limite do cache
- **THEN** a troca termina normalmente e os menos usados podem sair do cache depois, pelo despejo normal

### Requirement: Sob demanda para espelho baixa só o que falta
Ao trocar de sob demanda para espelho, o conteúdo em cache SHALL ser colocado na pasta como arquivos sincronizados, e só os arquivos fora do cache MUST ser baixados. Antes de confirmar, o sistema SHALL informar o tamanho a baixar e MUST recusar a troca se o espaço livre no disco não comportar esse tamanho com uma folga de 10%.

#### Scenario: Estimativa antes de confirmar
- **WHEN** o usuário consulta a troca para espelho de um par com 40 GB no provedor e 2 GB em cache
- **THEN** o sistema informa que vai baixar 38 GB e quanto há de espaço livre, sem mudar nada

#### Scenario: Espaço insuficiente
- **WHEN** o usuário confirma a troca para espelho, mas o disco tem menos espaço livre do que o necessário
- **THEN** a troca é recusada com a diferença em GB e o par continua sob demanda

#### Scenario: Troca concluída
- **WHEN** a troca para espelho é confirmada com espaço suficiente
- **THEN** a pasta deixa de ser montagem, os arquivos do cache aparecem nela sem novo download e os demais são baixados pelo ciclo normal do espelho

### Requirement: Troca pela CLI e pelo painel
A troca SHALL estar disponível na CLI, com uma opção de simulação que só mostra a estimativa, e no painel da barra. Durante a troca, o status do par MUST indicar que ela está em andamento.

#### Scenario: Simulação pela CLI
- **WHEN** o usuário roda a troca com a opção de simulação
- **THEN** a saída mostra o modo de destino, quanto será reaproveitado, quanto será baixado e o espaço livre, e nada é alterado
