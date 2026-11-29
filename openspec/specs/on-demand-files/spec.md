# on-demand-files Specification

## Purpose

Define como um par no modo sob demanda mostra a árvore remota inteira na pasta local sem ocupar espaço, baixa o conteúdo só quando um arquivo é aberto e mantém um cache local limitado, com arquivos fixados para uso offline.

## Requirements

### Requirement: Modo do par
Cada par SHALL ter um modo, `mirror` (padrão) ou `on-demand`. Configurações sem o campo MUST continuar funcionando como `mirror`. Um par sob demanda MUST NOT ser criado numa pasta local que já tenha conteúdo.

#### Scenario: Configuração antiga
- **WHEN** o daemon carrega um `config.toml` cujos pares não têm o campo de modo
- **THEN** todos os pares funcionam como espelho, exatamente como antes

#### Scenario: Pasta local com arquivos
- **WHEN** o usuário cria um par sob demanda apontando para uma pasta que contém arquivos
- **THEN** o comando falha com mensagem explicando que a pasta precisa estar vazia, e nada é criado

### Requirement: Navegação sem download
Com o par sob demanda ativo, a pasta local SHALL mostrar todos os arquivos e pastas da raiz remota do par, com nome, tamanho e data de modificação remotos. Listar pastas e consultar atributos MUST NOT baixar conteúdo de arquivos.

#### Scenario: Listar uma pasta grande
- **WHEN** o usuário lista uma pasta remota com 5 mil arquivos que nunca foram abertos
- **THEN** os 5 mil nomes aparecem com os tamanhos remotos, nenhum conteúdo é baixado e o uso do cache não muda

#### Scenario: Espaço em disco
- **WHEN** o usuário consulta o espaço usado pela pasta do par antes de abrir qualquer arquivo
- **THEN** o espaço ocupado no disco local é só o do cache, não o tamanho total do drive

### Requirement: Download ao abrir
Ao abrir um arquivo que não está no cache, o sistema SHALL baixar o conteúdo, conferir o hash informado pelo provedor e só então entregar os dados. Se o hash não conferir, a abertura MUST falhar com erro de E/S e nenhum dado parcial ou incorreto pode ser entregue.

#### Scenario: Primeira abertura
- **WHEN** o usuário abre um PDF de 8 MB que nunca foi aberto
- **THEN** a abertura espera o download terminar, o conteúdo lido é idêntico ao remoto e o arquivo passa a constar no cache

#### Scenario: Hash divergente
- **WHEN** o conteúdo baixado não confere com o hash do provedor
- **THEN** a abertura falha com erro de E/S, o cache não guarda o conteúdo e a próxima abertura tenta baixar de novo

#### Scenario: Segunda abertura
- **WHEN** o usuário abre de novo um arquivo cujo conteúdo em cache corresponde à revisão remota atual
- **THEN** nenhum download acontece

### Requirement: Documentos nativos do Google
Documentos, Planilhas e Apresentações do Google SHALL aparecer na montagem como atalhos `.gdoc`/`.gsheet`/`.gslides`, com o mesmo conteúdo do modo espelho, gerado localmente, sem rede e sem ocupar o cache.

#### Scenario: Abrir atalho offline
- **WHEN** o usuário abre um `.gdoc` da montagem sem conexão de rede
- **THEN** o conteúdo do atalho é entregue normalmente e o documento pode ser aberto pelo `open-url` quando a rede voltar

### Requirement: Cache com limite
O cache de conteúdo de cada par SHALL respeitar um limite de tamanho configurável. Ao passar do limite, o sistema MUST liberar espaço removendo primeiro os arquivos usados há mais tempo, e MUST NOT remover arquivos fixados, abertos ou com edição ainda não enviada.

#### Scenario: Limite atingido
- **WHEN** abrir um arquivo novo faria o cache passar do limite
- **THEN** os arquivos não fixados usados há mais tempo saem do cache até caber, e continuam visíveis na montagem para serem baixados de novo quando abertos

#### Scenario: Só sobram itens protegidos
- **WHEN** o cache está cheio apenas de arquivos fixados, abertos ou com edição pendente
- **THEN** o novo arquivo é baixado mesmo assim, o status do par mostra um aviso de cache acima do limite e nenhum item protegido é removido

### Requirement: Manter offline
O usuário SHALL poder fixar e desafixar arquivos ou pastas pela CLI. Um item fixado MUST ser baixado logo depois de fixado, MUST continuar no cache e MUST acompanhar as novas revisões remotas. Numa pasta fixada, isso vale também para os arquivos que forem criados nela depois.

#### Scenario: Fixar uma pasta
- **WHEN** o usuário fixa a pasta `Projetos`
- **THEN** todos os arquivos dela são baixados em segundo plano, e um arquivo criado depois em `Projetos` no remoto também é baixado

#### Scenario: Desafixar
- **WHEN** o usuário desafixa a pasta `Projetos`
- **THEN** os arquivos continuam no cache, mas voltam a poder sair dele pelo despejo normal

### Requirement: Mudanças remotas
Mudanças feitas no remoto SHALL aparecer na montagem no ciclo seguinte de mudanças remotas: itens novos, renomeados, movidos e apagados. Quando a revisão remota de um arquivo em cache muda e não há edição local pendente, a cópia em cache MUST ser invalidada, e a próxima leitura MUST entregar o conteúdo novo.

#### Scenario: Arquivo editado no remoto
- **WHEN** um arquivo que já está em cache é editado pela interface web do provedor
- **THEN** depois do ciclo seguinte, abrir o arquivo na montagem entrega o conteúdo novo

#### Scenario: Arquivo apagado no remoto
- **WHEN** um arquivo é apagado no remoto
- **THEN** ele some da montagem depois do ciclo seguinte e sua cópia sai do cache

### Requirement: Funcionamento offline
Sem rede, a navegação SHALL continuar funcionando com a última árvore remota conhecida, e os arquivos em cache MUST continuar legíveis. Abrir um arquivo fora do cache sem rede MUST falhar com erro, nunca entregar conteúdo vazio. O status do par MUST mostrar o estado offline.

#### Scenario: Abrir arquivo sem rede
- **WHEN** o usuário abre, sem rede, um arquivo que não está no cache
- **THEN** a abertura falha com erro de E/S, o arquivo continua listado com o tamanho remoto e o status do par mostra "offline"

### Requirement: Montagem gerida pelo daemon
O daemon SHALL montar a pasta de cada par sob demanda ao iniciar e desmontá-la ao encerrar ou ao pausar o par. Uma montagem deixada por uma queda anterior MUST ser desfeita antes de montar de novo. Se não for possível montar, o par MUST ficar em erro, com a causa no status, sem afetar os demais pares.

#### Scenario: Queda do daemon
- **WHEN** o daemon é encerrado à força e iniciado de novo
- **THEN** a montagem antiga é desfeita, a pasta é montada de novo e o par volta a funcionar sem intervenção

#### Scenario: Par pausado
- **WHEN** o usuário pausa um par sob demanda
- **THEN** a pasta é desmontada e fica vazia até o par ser retomado

### Requirement: Status do cache
O status de cada par sob demanda SHALL informar o modo, o espaço usado pelo cache, o limite configurado e a quantidade de envios pendentes. O formato MUST continuar compatível com os leitores atuais do status.

#### Scenario: Widget antigo
- **WHEN** um widget que não conhece os campos novos lê o status de um daemon com um par sob demanda
- **THEN** o widget continua exibindo os pares normalmente
