# Proposal

## Why

Ver INTENT.md. Em resumo: os dois provedores guardam versões anteriores de cada arquivo, mas o
omarchy-drive não deixa vê-las, recuperá-las nem compartilhar o link de um arquivo sem abrir a
interface web. A solução precisa ser independente de gerenciador de arquivos (o usuário usa o
Flea). Além disso, cada envio ao OneDrive gera hoje duas versões, uma pelo conteúdo e outra por um
`PATCH` que só acerta a data de modificação, o que poluiria o histórico exibido.

## What Changes

- **Histórico de versões de um arquivo:** lista com data, tamanho e quem alterou, quando o provedor
  informa, para qualquer arquivo de um par, nos modos espelho e sob demanda e nos dois provedores.
- **Restaurar uma versão:** o conteúdo dela vira a versão atual no provedor. O histórico é mantido
  (no OneDrive pelo `restoreVersion`; no Drive enviando o conteúdo da revisão como nova versão), e
  a cópia local acompanha pelo ciclo normal, sem gerar conflito.
- **Salvar uma versão antiga em outro lugar:** grava a versão escolhida num caminho fora da pasta
  sincronizada (padrão: `~/Downloads`), sem tocar no arquivo atual.
- **Link do arquivo:** copia para a área de transferência o link do arquivo no provedor (Drive
  `webViewLink`, Graph `webUrl`) ou o abre no navegador.
- **CLI:** `versions <caminho> [--json]`, `restore <caminho> <versão>`,
  `save-version <caminho> <versão> [destino]` e `link <caminho> [--copy|--open]`.
- **Painel:**
  - o navegador "Arquivos" passa a existir também nos pares espelho (sem as ações de cache);
  - cada arquivo ganha as ações "Versões", "Copiar link" e "Abrir no navegador";
  - "Versões" lista o histórico com "Restaurar" e "Salvar cópia".
- **Uma versão por envio no OneDrive:** arquivos com conteúdo passam a subir pela sessão de upload,
  com a data de modificação no próprio envio (os vazios continuam no `PUT`), e o `PATCH` de data
  sai. A premissa é conferida com envios reais antes da mudança, e há plano B no design.
- **Com o daemon rodando, versões e links passam por ele**, entre as passadas do par: um só
  processo renova o token, e a conferência de alteração pendente não corre contra um ciclo.

## Capabilities

### New Capabilities

- `file-versions`: histórico de versões de um arquivo, restaurar e salvar uma versão antiga, pela
  CLI e pelo painel, nos dois modos e provedores.
- `file-links`: link de um arquivo no provedor, copiado para a área de transferência ou aberto no
  navegador.

### Modified Capabilities

- `drive-panel`: o cartão de par espelho passa a ter a ação "Arquivos", e o navegador de arquivos
  ganha as ações de versões e link (requisitos "Cartão de cada par" e "Navegador de arquivos no
  painel").
- `onedrive-sync`: novo requisito de que um envio gera uma única versão no histórico do OneDrive.

## Impact

- **Provider:** quatro métodos novos na trait (`versions`, `download_version`, `restore_version` e
  `web_link`), com implementação nos dois provedores e no `MemProvider` dos testes. O upload do
  OneDrive muda para os arquivos pequenos.
- **Núcleo:** resolução de caminho para item remoto nos dois modos (`base` no espelho, visão no sob
  demanda) e a listagem de pasta para pares espelho, que hoje só existe no sob demanda.
- **CLI e daemon:** comandos novos; restaurar avisa o daemon para sincronizar o par na hora.
- **Widget:** ações novas no `FileBrowser.qml`, que passa a funcionar nos pares espelho, e
  traduções novas.
- **Dependências:** `wl-copy` (pacote `wl-clipboard`, já presente no Omarchy) para copiar o link.
- **Fora do escopo:** permissões de compartilhamento, histórico de pastas, de apagados e de
  documentos nativos do Google, e comparação entre versões (ver INTENT.md).
