# Proposal

## Why

Com o modo sob demanda pronto, faltam as duas coisas que tornam os clientes oficiais confortáveis.
A primeira é escolher, por par, entre espelhar ou fazer streaming, e poder trocar depois sem
recomeçar do zero. Hoje o modo é fixado no `pair add`: para mudar é preciso remover o par e baixar
ou listar tudo de novo. A segunda é decidir, arquivo por arquivo, o que fica sempre no disco ("Sempre
manter neste dispositivo") e o que pode sair ("Liberar espaço"), vendo o estado de cada item. Hoje
isso só existe no `pin`/`unpin` da CLI, sem nenhuma indicação visual. O usuário não usa o Nautilus
(usa o Flea), então a solução não pode depender de extensão de gerenciador de arquivos: precisa
morar na própria interface do omarchy-drive e ser legível por qualquer ferramenta. Além disso, o
painel da barra cresceu por acréscimo e já não deixa claro o modo de cada par, o uso do cache nem
onde ficam as ações.

## What Changes

- **Troca de modo de um par existente**, nos dois sentidos, reaproveitando o que já está no disco:
  - **espelho → sob demanda:** os arquivos sincronizados viram o cache, sem baixar de novo;
  - **sob demanda → espelho:** o cache volta para a pasta e só o que falta é baixado, com aviso
    prévio do tamanho e conferência do espaço livre.

  A troca exige o par sem alterações pendentes e pode ser feita pela CLI (`pair mode`) ou pelo
  painel.
- **Disponibilidade por arquivo no modo sob demanda.** Cada item tem um estado: na nuvem,
  disponível offline (em cache), sempre offline (fixado, por ele ou por uma pasta acima) ou
  enviando (alteração pendente). As ações são "Sempre manter offline" (fixar e baixar) e "Liberar
  espaço" (desafixar e tirar do cache o que pode ser baixado de novo).
- **Acesso independente do gerenciador de arquivos:**
  - **painel:** navegador de arquivos dentro do painel da barra, com pastas, estados e ações por
    item;
  - **CLI:** `ls <caminho> [--json]` com o estado de cada item, `free <caminho>` e os `pin`/`unpin`
    que já existem;
  - **qualquer ferramenta:** atributo estendido somente leitura `user.omarchy-drive.state` em cada
    item da montagem (por exemplo, `getfattr`).
- **Painel redesenhado:**
  - **cartões de par:** modo, conta, estado, barra de uso do cache, envios pendentes e ações
    (abrir pasta, arquivos, configurar, pausar);
  - **área "Configurar" expansível:** modo, limite do cache, "Liberar espaço", "Manter tudo offline"
    e remover o par, com confirmação;
  - **contas:** "Adicionar pasta" em qualquer conta, escolhendo o modo, em vez do botão único de
    par padrão.
- CLI: `pair mode <par> <mirror|on-demand> [--dry-run] [--json]`, `pair set <par> --cache-max <GB>`,
  `ls`, `free`. As operações de disponibilidade passam pelo daemon quando ele está rodando, para
  respeitar arquivos abertos e avisar a montagem.

## Capabilities

### New Capabilities

- `pair-mode-switch`: troca do modo de um par existente, nos dois sentidos, com reaproveitamento
  dos arquivos locais, pré-condições, estimativa de download e conferência de espaço.
- `file-availability`: estado por item no modo sob demanda e as ações "Sempre manter offline" e
  "Liberar espaço", expostos pela CLI, pelo daemon e pelo atributo estendido da montagem.
- `drive-panel`: organização do painel da barra (cartões de par, área de configuração, navegador
  de arquivos e adicionar pasta por conta).

### Modified Capabilities

Nenhuma em `openspec/specs/`, que ainda está vazio: as changes `proximos-passos-paridade` e
`arquivos-sob-demanda-fuse` não foram arquivadas. Esta change complementa os requisitos de
`account-login-ui` (painel) e `on-demand-files` (fixar), que estão nessas changes.

## Impact

- **Núcleo (`core`):**
  - conversão de modo: migração dos arquivos do espelho para o cache, e do cache para o espelho com
    a base de sincronização preenchida;
  - cálculo do estado por item e "liberar espaço" de um item ou de uma subárvore.
- **FUSE (`crates/fuse`):** `getxattr` e `listxattr` do estado.
- **Daemon e IPC (`app`):** requisições novas no socket (listar pasta, disponibilidade, troca de
  modo). A troca de modo para o par, converte e reinicia no modo novo.
- **CLI:** comandos `pair mode`, `pair set`, `ls` e `free`.
- **Widget (`shell-plugin`):** reorganização do `Panel.qml` em componentes, `Process` com
  `StdioCollector` para ler a saída JSON da CLI e traduções novas.
- **Fora do escopo:**
  - integração específica com gerenciadores de arquivos (menus, emblemas);
  - "Sempre offline" no modo espelho, onde tudo já está no disco (o sync seletivo `--include` segue
    pela CLI);
  - mover a pasta local de um par.
