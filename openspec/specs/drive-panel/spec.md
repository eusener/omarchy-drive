# drive-panel Specification

## Purpose

Define a organização do painel do Drive Sync na barra: como cada par é apresentado, onde ficam as configurações, como navegar pelos arquivos de um par sob demanda e como adicionar pastas a uma conta.

## Requirements

### Requirement: Cartão de cada par
Cada par SHALL ser apresentado num cartão com nome, conta (e-mail), modo (Espelho ou Sob demanda), estado e ações para abrir a pasta, configurar e pausar ou retomar. Todo par SHALL ter a ação "Arquivos". Pares sob demanda SHALL mostrar também uma barra de uso do cache (usado e limite) e os envios pendentes.

#### Scenario: Par sob demanda
- **WHEN** o painel mostra o par `onedrive` em modo sob demanda, com 3,9 MB de 10 GB em cache
- **THEN** o cartão mostra "Sob demanda", a conta eusener@hotmail.com, uma barra de uso quase vazia com "3,9 MB de 10 GB" e as ações Abrir, Arquivos, Configurar e Pausar

#### Scenario: Par espelho
- **WHEN** o painel mostra um par espelho
- **THEN** o cartão mostra "Espelho" e a ação Arquivos, sem a barra de cache

### Requirement: Área de configuração do par
A ação "Configurar" SHALL expandir, dentro do próprio cartão, as opções do par: modo, limite do cache (sob demanda), "Liberar espaço" e "Manter tudo offline" (sob demanda) e remover o par. Trocar o modo e remover o par MUST pedir confirmação no próprio painel, e a confirmação da troca para espelho MUST mostrar quanto será baixado e o espaço livre.

#### Scenario: Trocar para espelho pelo painel
- **WHEN** o usuário escolhe "Espelho" na configuração de um par sob demanda
- **THEN** o painel mostra quanto será baixado e o espaço livre, e só troca depois de o usuário confirmar

#### Scenario: Ajustar o limite do cache
- **WHEN** o usuário escolhe 20 GB como limite do cache de um par
- **THEN** o limite passa a valer sem reiniciar a montagem, e a barra de uso do cartão passa a mostrar "de 20 GB"

#### Scenario: Troca recusada
- **WHEN** a troca é recusada (por exemplo, por envios pendentes)
- **THEN** o painel mostra o motivo no cartão e o par continua no modo atual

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

### Requirement: Adicionar pasta a uma conta
Cada conta SHALL ter a ação "Adicionar pasta", que cria um par escolhendo o modo (Espelho ou Sob demanda) e usando uma pasta local padrão sugerida pelo provedor (`~/GoogleDrive`, `~/OneDrive`, com o nome da conta se já estiver em uso). O padrão sugerido MUST ser Sob demanda.

#### Scenario: Segunda pasta de uma conta
- **WHEN** o usuário aciona "Adicionar pasta" numa conta que já tem um par em `~/OneDrive`
- **THEN** o painel sugere `~/OneDrive-<conta>`, com Sob demanda selecionado, e cria o par ao confirmar

### Requirement: Ações de versões e link por arquivo
No navegador de arquivos, em qualquer modo, cada arquivo SHALL oferecer "Versões", "Copiar link" e "Abrir no navegador". "Versões" SHALL listar o histórico na própria linha, com "Restaurar" (com confirmação) e "Salvar cópia" em cada versão anterior. Sucesso e erro de cada ação MUST aparecer na linha do arquivo.

#### Scenario: Ações num par espelho
- **WHEN** o usuário abre o menu de um arquivo no navegador de um par espelho
- **THEN** aparecem "Versões", "Copiar link" e "Abrir no navegador"

#### Scenario: Salvar cópia pelo painel
- **WHEN** o usuário aciona "Salvar cópia" numa versão antiga
- **THEN** a linha informa o caminho em que a cópia foi gravada, na pasta de downloads
