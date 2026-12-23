# Conformidade, qualidade e trilha de auditoria


## 1. GNOME: o que é convenção e o que é requisito

Construir com GTK4/libadwaita não transforma um aplicativo automaticamente em projeto oficial GNOME. A estrutura de diretórios de um repositório **não é imposta de forma única** pelo GNOME.

O DriveSync seguirá voluntariamente as práticas da plataforma: GNOME Human Interface Guidelines, recursos da GTK, metadados Desktop/AppStream, ícone adequado, acessibilidade, localização Gettext e integração com o sistema. A arquitetura Rust, a interface GTK4/libadwaita, a separação entre Engine e GUI e a organização dos módulos são decisões do DriveSync, não certificações.

### GNOME Circle

O GNOME Circle distingue projetos independentes que utilizam a plataforma e passam por critérios de qualidade e manutenção. Sua participação não é pressuposta:

- O projeto deve ter licença aprovada pela OSI, utilizar ou estender a plataforma e atender aos critérios do comitê.
- Não é necessário hospedar o código no GitLab do GNOME.
- O projeto não poderá usar marcas ou textos que sugiram ser software oficial do GNOME antes de autorização.
- A candidatura demanda revisão humana e não é garantida.

**Situação temporal:** em 29/05/2026, o comitê anunciou suspensão temporária de novas candidaturas; atualização publicada em 07/10/2026 indicava trabalho para reduzir a fila, ainda sem garantia de reabertura. Reavaliar o estado no momento de uma candidatura. Também há política de IA para novas submissões ao Circle; consultar a versão vigente antes de submetê-las.

Referências:
- [GNOME Circle](https://circle.gnome.org/)
- [Política de software GNOME (arquivo)](https://wiki.gnome.org/Foundation%282f%29SoftwarePolicy.html)
- [Circle — comunicado de maio de 2026](https://blogs.gnome.org/sophieh/2026/05/29/updates-from-the-circle-committee/)
- [Circle — atualização de outubro de 2026](https://blogs.gnome.org/psauberz/2026/10/07/fellowship-update-2026-10-07/)
- [GNOME HIG](https://developer.gnome.org/hig/)

## 2. Políticas Flathub

A publicação no Flathub é uma **etapa futura** com análise própria. As políticas atuais incluem:

- Conteúdo funcional, manutenção demonstrável e histórico de desenvolvimento consistente.
- Construção das fontes e dependências reproduzível, sem downloads no build do serviço.
- Runtime ainda suportado, metadados válidos, licenças corretas e traduções de qualidade.
- Permissões estritamente necessárias e uso de portais quando exigido.
- Restrições a aplicativos cujo funcionamento essencial dependa de componentes do host ou de um ambiente gráfico específico.
- Processo de envio por submissão e revisão, independente do repositório upstream.

A versão de desenvolvimento não é substituta de uma release estável para a submissão inicial. Um projeto recém-criado pode não atender imediatamente às exigências de histórico/manutenção, ainda que compile corretamente.

### Material assistido por IA

O mantenedor pode usar ferramentas assistidas por IA como apoio à implementação **com controle das decisões e revisão humana**. Para um eventual envio ao Flathub, as regras atuais devem ser respeitadas independentemente dessa revisão:

1. Declarar materiais gerados ou assistidos por IA incorporados ao aplicativo ou ao empacotamento, identificando as partes e a extensão aproximada.
2. Não incluir conteúdo gerado ou assistido por IA nos **manifestos submetidos ao Flathub**; a preparação do manifesto oficial é manual.
3. Realizar pessoalmente a submissão e as interações com os revisores. Não usar agentes para abrir ou automatizar a PR, nem para gerar suas mensagens de commit, descrição, comentários de revisão ou respostas. Não solicitar revisão por agentes de IA.
4. Confirmar políticas atualizadas na data de publicação.

#### Registro interno do uso conhecido de IA

Este registro auxilia a auditoria do projeto upstream. Não é texto de PR ou de
resposta para submissão. O mantenedor deve redigir pessoalmente a declaração
com base no histórico completo e nos materiais efetivamente distribuídos.

As decisões e a revisão humana permanecem sob responsabilidade do mantenedor.
Isso não remove a origem assistida por IA nem substitui a declaração de escopo.
A presença de ferramentas de IA no desenvolvimento não significa que o aplicativo
ofereça funcionalidades de IA ao usuário.

| Parte | Escopo a auditar |
| --- | --- |
| Engine Rust | Detectores, inventário, análise, operações, orquestração e persistência. |
| GUI GTK4/libadwaita | Componentes, estados, preferências, configuração de contas e resolução de conflitos. |
| Integrações | Contrato D-Bus, autenticação, provedores e extensões de desktop. |
| Testes e CI | Testes unitários, integração, simulações, scripts e workflows. |
| Distribuição | Metadados Desktop/AppStream, traduções, ícones, documentação, site e empacotamento. |

O uso de assistência por IA no desenvolvimento é conhecido, mas a extensão por arquivo e a proporção total não foram apuradas nesta adaptação. O mantenedor deve reconciliar o registro com commits, conversas e ferramentas utilizadas, sem inventar percentuais.

A procedência do manifesto Flatpak upstream deve ser verificada. O manifesto oficial destinado ao Flathub deve ser elaborado pessoalmente pelo mantenedor, conforme a política vigente; copiar ou revisar material assistido não altera sua origem.

Pesquisa, discussão e depuração sem incorporação de material gerado recebem
tratamento distinto na política. Materiais efetivamente incorporados devem entrar no levantamento de divulgação.
A declaração não garante aceitação nem cria exceção para manifestos.

Essas regras são obrigações externas de um canal de distribuição, não restrições arbitrárias de arquitetura do DriveSync. A documentação técnica pode registrar decisões e apresentar origem e revisão de alterações para fins de auditabilidade.

Referências:
- [Flathub — Requirements e política de IA](https://docs.flathub.org/docs/for-app-authors/requirements)
- [Flathub — Submission](https://docs.flathub.org/docs/for-app-authors/submission)

### Dependências do host e integração com o desktop

O DriveSync utiliza uma Engine de sincronização e uma GUI GTK4/libadwaita, com comunicação por D-Bus. O Google Drive é o provedor atualmente previsto como suportado; OneDrive é uma integração futura, cuja disponibilidade não deve ser anunciada antes de comprovação.

As extensões GNOME Shell, Nautilus e eventuais integrações Dolphin devem permanecer opcionais. A sincronização essencial não deve depender de uma extensão ou de uma sessão GNOME específica.

O acesso persistente à raiz local é requisito funcional. Devem ser verificados os portais, as permissões de filesystem, a identidade da raiz e a recuperação após reinicialização, sem ampliar permissões silenciosamente. Qualquer acesso amplo à home exige justificativa e avaliação das alternativas.

Antes da submissão, comprovar em GNOME e KDE Plasma, sem extensões instaladas: autenticação, configuração de conta, sincronização, funcionamento com a GUI fechada, recuperação após reboot e tratamento de indisponibilidade do provedor. Testar também a comunicação D-Bus e as integrações opcionais separadamente.

Esses critérios são requisitos de validação, não evidências de aprovação pelo Flathub.

## 3. Critérios internos de qualidade

As seguintes validações devem fazer parte do desenvolvimento:

| Área | Evidência esperada |
| --- | --- |
| Código Rust | `cargo fmt --check`, `cargo clippy -- -D warnings` e revisão de arquitetura. |
| Engine | Testes de detecção local/remota, inventário, análise, operações e orquestração. |
| Provedores | Contratos independentes da GUI, mocks da API, paginação, alterações incrementais, limites e falhas HTTP. |
| Sincronização | Criação, edição, exclusão, renomeação, movimentação, conflitos e convergência nas direções suportadas. |
| Persistência | Recuperação após interrupção, idempotência, migrações, consistência do inventário e identidade da raiz. |
| Sob demanda | Materialização de `.dsync`, falhas de download e preservação dos dados. |
| Desempenho | Medição de RAM, CPU, I/O e requisições em repouso e sincronização, com diferentes tamanhos de repositório. |
| Assincronia | GUI responsiva, cancelamentos, backoff e tratamento de falhas de rede. |
| D-Bus | Compatibilidade dos contratos, sinais, reconexão e ciclo de vida da Engine independente da GUI. |
| Traduções | Compilação Gettext e inspeção manual em inglês e pt_BR. |
| Desktop | `desktop-file-validate`, validação AppStream, GSettings quando aplicável e recursos. |
| Flatpak | Build local, `flatpak-builder-lint`, teste de permissões mínimas e persistência após reboot. |
| Segurança | Tokens e conteúdo privado ausentes dos logs; revogação, isolamento de contas e proteção contra operações fora da raiz. |
| Interface | Estados de configuração, sincronização, atenção, erro, conflito e acessibilidade básica. |
| Extensões | Compatibilidade com a API D-Bus e funcionamento opcional, sem polling desnecessário. |
| Releases | Tag, changelog, versão rastreável, metainfo e artefatos produzidos pelo CI. |

A lista define critérios de aceitação. A cobertura efetiva e o estado dos workflows devem ser verificados na revisão do repositório; não se presume que todos os cenários estejam automatizados.

## 4. Padrões de revisão

- Alterações que afetem contratos devem preservar isolamento entre GUI, contrato D-Bus, Engine, persistência e provedores e atualizar os testes.
- Novas permissões de sandbox exigem justificativa escrita na documentação de integrações e segurança.
- Novos provedores exigem implementação do contrato e testes; não acoplar widgets ou regras centrais a APIs específicas de provedores.
- Novos textos visíveis precisam de marcação Gettext e revisão da tradução brasileira.
- Novas dependências devem ter finalidade, licença, compatibilidade com runtime e impacto no Flatpak verificados.
- Mudanças de identidade, App ID, licença, fluxo de autenticação ou dados persistidos exigem justificativa documentada.
- Desativar validações automatizadas exige registro do motivo e solução de acompanhamento.
- Revisão humana confirma legibilidade, segurança e aderência ao escopo, independentemente de como os trechos foram redigidos.

## 5. Auditoria e mudanças de decisão

A documentação técnica versionada no repositório é a **linha de base**. Uma alteração arquitetural significativa deverá modificar o documento correspondente na mesma PR/commit; quando necessário, incluir um pequeno registro de decisão com:

- contexto e problema;
- decisão tomada e alternativas consideradas;
- consequências/compatibilidade;
- necessidade de migração e de testes;
- referência ao commit ou PR.

É indispensável separar **decisão aprovada**, **implementação concluída** e **comprovação por testes**. Nenhum documento deve sugerir que uma integração, release ou conformidade já foi verificada quando ainda for apenas intenção.

## 6. Fontes externas para revalidação

- [GNOME Developer Documentation](https://developer.gnome.org/documentation/)
- [GNOME Human Interface Guidelines](https://developer.gnome.org/hig/)
- [GTK4 — documentação](https://docs.gtk.org/gtk4/)
- [Google Drive API](https://developers.google.com/workspace/drive/api/guides/about-sdk)
- [D-Bus — especificação](https://dbus.freedesktop.org/doc/dbus-specification.html)
- [Microsoft Graph — OneDrive](https://learn.microsoft.com/en-us/graph/api/resources/onedrive)
- [Rust Clippy](https://doc.rust-lang.org/clippy/)
- [Flatpak — permissões de sandbox](https://docs.flatpak.org/en/latest/sandbox-permissions.html)
- [Flathub — requisitos](https://docs.flathub.org/docs/for-app-authors/requirements)
- [Flathub — submissão](https://docs.flathub.org/docs/for-app-authors/submission)
