# Spec Delta

## ADDED Requirements

### Requirement: Um envio, uma versão
Cada envio de conteúdo ao OneDrive SHALL gerar exatamente uma versão nova no histórico do arquivo, inclusive para arquivos vazios. A data de modificação local MUST ir no próprio envio; se o servidor não a aplicar, o arquivo fica com a data do envio, e nenhum ajuste posterior que crie outra versão MUST ser feito.

#### Scenario: Envio de um arquivo pequeno
- **WHEN** um arquivo de 2 KB é editado localmente e enviado
- **THEN** o histórico do arquivo no OneDrive ganha exatamente uma versão

#### Scenario: Substituição de um arquivo grande
- **WHEN** um arquivo existente de 6 MB é editado localmente e enviado de novo
- **THEN** o histórico do arquivo no OneDrive ganha exatamente uma versão

#### Scenario: Arquivo vazio
- **WHEN** um arquivo de 0 byte é criado localmente e enviado
- **THEN** o arquivo aparece no OneDrive com uma única versão
