# file-links Specification

## Purpose

Define como o usuário obtém o link de um arquivo sincronizado no provedor, para compartilhar com quem já tem acesso ou abrir no navegador, sem depender de gerenciador de arquivos.

## Requirements

### Requirement: Link de um arquivo no provedor
Para um arquivo ou pasta de um par, o sistema SHALL obter o link do item na interface web do provedor. O link MUST ser o que o provedor oferece para quem já tem acesso; o sistema MUST NOT criar nem alterar permissões de compartilhamento. Itens ainda não enviados MUST ser recusados com mensagem clara.

#### Scenario: Link de um arquivo
- **WHEN** o usuário pede o link de um arquivo de um par do OneDrive
- **THEN** o sistema devolve o endereço do arquivo no OneDrive na web, e as permissões do arquivo não mudam

#### Scenario: Item novo ainda não enviado
- **WHEN** o usuário pede o link de um arquivo recém-criado que ainda não subiu
- **THEN** o pedido é recusado com mensagem dizendo que o arquivo ainda está sendo enviado

### Requirement: Copiar link e abrir no navegador
O sistema SHALL copiar o link para a área de transferência da sessão Wayland ou abri-lo no navegador padrão, pela CLI e pelo navegador de arquivos do painel. A cópia MUST terminar em até 5 segundos sem prender quem a pediu. Se não for possível copiar, a CLI MUST mostrar o link e avisar, e o painel MUST mostrar o link na linha do arquivo para seleção manual.

#### Scenario: Copiar pelo painel
- **WHEN** o usuário aciona "Copiar link" num arquivo no navegador do painel
- **THEN** o link fica na área de transferência e o painel confirma "Link copiado"

#### Scenario: Cópia indisponível
- **WHEN** não há ferramenta de área de transferência na sessão
- **THEN** o painel mostra o link na linha do arquivo e avisa que não foi possível copiar

#### Scenario: Abrir no navegador pela CLI
- **WHEN** o usuário pede para abrir no navegador um arquivo de um par do Google Drive
- **THEN** o navegador padrão abre o arquivo no Google Drive
