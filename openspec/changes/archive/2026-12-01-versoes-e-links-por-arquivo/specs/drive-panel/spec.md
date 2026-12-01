# Spec Delta

## MODIFIED Requirements

### Requirement: Cartão de cada par
Cada par SHALL ser apresentado num cartão com nome, conta (e-mail), modo (Espelho ou Sob demanda), estado e ações para abrir a pasta, configurar e pausar ou retomar. Todo par SHALL ter a ação "Arquivos". Pares sob demanda SHALL mostrar também uma barra de uso do cache (usado e limite) e os envios pendentes.

#### Scenario: Par sob demanda
- **WHEN** o painel mostra o par `onedrive` em modo sob demanda, com 3,9 MB de 10 GB em cache
- **THEN** o cartão mostra "Sob demanda", a conta eusener@hotmail.com, uma barra de uso quase vazia com "3,9 MB de 10 GB" e as ações Abrir, Arquivos, Configurar e Pausar

#### Scenario: Par espelho
- **WHEN** o painel mostra um par espelho
- **THEN** o cartão mostra "Espelho" e a ação Arquivos, sem a barra de cache

### Requirement: Navegador de arquivos no painel
A ação "Arquivos" SHALL abrir, dentro do painel, uma lista da pasta atual do par (pastas primeiro, depois por nome), com um caminho clicável para voltar, e cada item mostrando nome, tamanho e um ícone do estado: nos pares sob demanda, na nuvem, offline, sempre offline ou enviando; nos pares espelho, sincronizado ou enviando. Pastas MUST abrir ao serem clicadas. Nos pares sob demanda, cada item SHALL oferecer "Sempre manter offline" ou "Liberar espaço" conforme o estado.

#### Scenario: Navegar e fixar
- **WHEN** o usuário abre "Arquivos" do par `onedrive`, entra em `99_PROJETOS` e aciona "Sempre manter offline" num arquivo
- **THEN** o ícone do arquivo muda para o de sempre offline (passando por baixando, se não estava em cache) sem fechar o navegador

#### Scenario: Pasta grande
- **WHEN** a pasta aberta tem mais de 500 itens
- **THEN** o painel mostra os 500 primeiros (pastas primeiro, depois por nome) e informa quantos ficaram de fora, sem travar a barra

#### Scenario: Par espelho
- **WHEN** o usuário abre "Arquivos" de um par espelho
- **THEN** a lista mostra o que está na pasta local do par (sem os itens ignorados; um arquivo que só existe no remoto aparece depois de baixado), cada arquivo como sincronizado ou enviando, sem as ações de cache

## ADDED Requirements

### Requirement: Ações de versões e link por arquivo
No navegador de arquivos, em qualquer modo, cada arquivo SHALL oferecer "Versões", "Copiar link" e "Abrir no navegador". "Versões" SHALL listar o histórico na própria linha, com "Restaurar" (com confirmação) e "Salvar cópia" em cada versão anterior. Sucesso e erro de cada ação MUST aparecer na linha do arquivo.

#### Scenario: Ações num par espelho
- **WHEN** o usuário abre o menu de um arquivo no navegador de um par espelho
- **THEN** aparecem "Versões", "Copiar link" e "Abrir no navegador"

#### Scenario: Salvar cópia pelo painel
- **WHEN** o usuário aciona "Salvar cópia" numa versão antiga
- **THEN** a linha informa o caminho em que a cópia foi gravada, na pasta de downloads
