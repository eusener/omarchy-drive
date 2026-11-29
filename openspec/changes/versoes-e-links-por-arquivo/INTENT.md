---
change: versoes-e-links-por-arquivo
created: 2026-11-29
depends_on: []
---

# Intent: versões e links por arquivo

## Pedido original

> verifique o que falta no roadmap e proponha a próxima change

Entre as opções apresentadas (versões e links, banda e rede medida, compartilhados comigo, exportar
Docs), o usuário escolheu:

> Versões e links (Recomendado): histórico de versões, restaurar e salvar versão antiga, copiar link
> e abrir no navegador, pela CLI e pelo navegador de arquivos do painel, nos dois modos e provedores.

## Problema

O Google Drive e o OneDrive guardam as versões anteriores de cada arquivo, mas pelo omarchy-drive
não há como vê-las nem recuperá-las. Quando uma edição, um conflito ou o próprio sync sobrescreve
algo, a única saída é abrir a interface web do provedor. Também não há como pegar o link de um
arquivo para mandar a alguém, nem abri-lo no navegador, sem sair do desktop. O usuário não usa o
Nautilus (usa o Flea), então a solução não pode depender de gerenciador de arquivos. Além disso,
cada envio ao OneDrive hoje gera duas versões no histórico, o que poluiria a lista exibida.

## Objetivo

Ver, recuperar e compartilhar versões e links de qualquer arquivo sincronizado sem sair do
omarchy-drive.

## Fora de escopo

- Criar ou alterar permissões de compartilhamento (convidar pessoas, link público): o link é o que
  o provedor já oferece para quem tem acesso.
- Histórico de pastas, de arquivos apagados (isso é a lixeira) e de documentos nativos do Google
  (Docs/Planilhas têm histórico próprio na web).
- Integração com gerenciadores de arquivos específicos.
- Comparar versões (diff) dentro do omarchy-drive.

## Critérios de sucesso

- Para um arquivo de um par (espelho ou sob demanda, Google ou OneDrive), o usuário lista as
  versões com data e tamanho, pela CLI e pelo painel.
- Restaurar uma versão faz o conteúdo dela virar a versão atual, nos dois lados, sem apagar o
  histórico e sem gerar conflito.
- Salvar uma versão antiga grava uma cópia num caminho escolhido, sem tocar no arquivo atual.
- "Copiar link" coloca na área de transferência o link do arquivo no provedor; "Abrir no navegador"
  abre esse link.
- Um envio ao OneDrive gera uma única versão nova no histórico.
- Validado contra as APIs reais dos dois provedores.

## Premissas e restrições

- O usuário roda o Omarchy com Wayland; copiar para a área de transferência usa a ferramenta da
  sessão (assumido `wl-copy`).
- O histórico disponível é o que cada provedor mantém (o Drive pode descartar revisões antigas de
  arquivos binários; o OneDrive guarda conforme a configuração da conta).
- Restaurar exige que o par não seja somente download.
- A validação real usa pastas de teste descartáveis nas contas do próprio usuário (Google e
  OneDrive), como nas changes anteriores, conferidas pelas APIs com `curl`; nada é feito em
  arquivos reais do usuário.
