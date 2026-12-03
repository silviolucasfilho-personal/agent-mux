---
name: spec-wave-preparar-specs
description: "Use para gerar o spec.md de TODAS as Features de uma milestone de uma vez: confere o ambiente antes de gastar modelo, gera, valida a estrutura, revisa o conjunto procurando contradições ENTRE as specs, mergeia os PRs e move as issues para 📋 Spec. Gatilhos: 'gera as specs da v06', 'roda os specs da milestone X', 'quero todas as features da v05.2 especificadas', 'gera as specs que faltam', 'quais features estão sem spec?', 'preciso das specs prontas antes de gerar os planos'. NÃO use para uma Feature isolada — aí é a skill spec (um passo) ou preparar-feature (a Feature inteira, até Ready)."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Bash(gh pr *)
  - Bash(gh run *)
  - Bash(gh api *)
  - Bash(git *)
  - Read
  - Glob
  - Grep
---

# Specs de uma milestone inteira

Levar todas as Features de uma milestone de "sem spec" até "spec revisada e mergeada na base, issue em 📋 Spec". São seis fases e a ordem importa: cada uma existe para que a seguinte não desperdice trabalho caro.

O custo real aqui não é tempo — é que **cada geração paga um modelo**. Um erro de configuração descoberto na sétima Feature custa sete gerações. Por isso a Fase 0 existe, e por isso a Fase 1 para na primeira falha em vez de seguir em frente.

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## Fase 0 — Preflight (nunca pule)

```bash
npx @spec-wave/cli@latest preflight --milestone <nome>
```

Um comando reporta: token utilizável, modo de execução (config × variável do repositório), se a publicação por Pull Request funciona, as Features da milestone com o estado do `spec.md` de cada uma, e labels de gatilho grudadas. Sai com código 1 se houver bloqueio. `--json` devolve o mesmo relatório para você ramificar.

**Leia a coluna de estado de cada Feature antes de agir** — ela não é `existe`/`não existe`:

| Estado | O que significa | O que fazer |
|---|---|---|
| `· gerar` | não existe em lugar nenhum | entra na rodada |
| `✓ na base` / `✓ no disco` | já mergeada | não gerar |
| `⏳ em PR aberto` | gerada, aguardando revisão/merge | **não gerar** — regerar descarta a revisão e paga o modelo de novo |
| `⚠ em branch sem PR` | commit passou, PR não nasceu | abrir o PR; ver `reference/armadilhas.md` |
| `? indeterminado` | a consulta falhou | confirmar antes, para não pagar duas vezes |

Se qualquer bloqueio aparecer, **resolva antes de gerar**. As causas estão em `reference/armadilhas.md`; leia esse arquivo agora se for a primeira vez que você roda esta skill neste repositório.

Confirme **duas** coisas com o usuário antes de começar — é a última chance barata de descobrir que a milestone errada foi escolhida, e a única de decidir onde a rodada roda:

1. **a lista de Features** que serão geradas;
2. **o modo de execução** — `actions` ou `local`. O preflight diz qual está configurado hoje; isso é o *default* da pergunta, não a resposta. Os custos dos dois são diferentes o bastante (Fase 1) para a escolha ser dele, não sua.

## Fase 1 — Gerar

**O modo de execução decide como acionar** — e ele é o que o usuário respondeu na Fase 0, não o que o preflight encontrou configurado:

| Modo | Como acionar | O que custa |
|---|---|---|
| `actions` | aplicar a label `spec-wave:spec` | minutos de GitHub Actions; roda em paralelo e não prende a máquina |
| `local` | `npx @spec-wave/cli@latest run <issue>`, com `--dry-run` antes | nenhum minuto de CI; alguns minutos por Feature, mas a máquina fica ocupada |

**Se a resposta diferir do que está configurado, troque o modo antes de gerar** — não tente acionar "do outro jeito" por cima da configuração atual:

```bash
npx @spec-wave/cli@latest mode <actions|local>
```

Três consequências que impedem essa troca de ser um detalhe desta rodada — diga-as ao usuário **antes** de executar, porque duas delas sobrevivem à rodada:

- **a escolha vale para todo mundo.** O `mode` escreve os dois lados do interruptor: o `.spec-wave.json` e a variável de repositório `SPEC_WAVE_EXECUTION`, que o `if:` de cada job avalia. Quem rodar o fluxo depois de você herda o modo que você deixou.
- **a variável exige permissão de administração.** Sem ela o comando grava só o config e diz o que faltou — e os dois lados passam a divergir: você acha que desarmou os workflows, e eles continuam disparando.
- **o `.spec-wave.json` fica modificado localmente.** Commite, senão quem clona o repositório (dev-agent, Actions) continua lendo o modo antigo.

**No modo `local`, NÃO aplique label de gatilho.** O `run` não aplica nenhuma, e aplicá-la à mão põe a label e o `run` no mesmo passo da mesma Feature — o modelo é pago duas vezes.

**Os dois modos fazem a mesma coisa:** geram o documento e o publicam **via API, em branch própria por Feature (`spec-wave/<issue>-spec`), abrindo um PR**. Nada é escrito no seu checkout — confirme com `git status` na primeira geração.

Cada `run` termina dizendo em qual PR o documento saiu, e avisando que *o próximo passo do fluxo lê o documento da branch base* — ou seja, o merge é pré-requisito do `plan`, não um detalhe de arrumação.

### Uma canária, depois em paralelo

Nem tudo de uma vez, nem tudo em série:

1. **Gere UMA sozinha e espere.** Ela custa uma geração e responde tudo que é sistêmico: credencial válida, permissão de publicar, modo correto, PR abrindo de fato. Um erro descoberto aqui custa 1 geração; descoberto na sétima, custa 7. **Se a canária falhar, não dispare mais nada.**
2. **Passando a canária, o resto sai em até 4 trilhas simultâneas.**

Paralelizar é seguro porque o lock da CLI é **por issue** (`.git/spec-wave/run-<n>.lock`) e a publicação é por API, em branch própria — issues diferentes nunca disputam nada.

O teto de 4 não vem da CLI, vem do backend: no modo `local` quem gera é o agente desta máquina, e outras sessões podem estar usando o mesmo. Vale conferir com `pgrep -af "spec-wave run"` antes. Em `actions` nada disso se aplica: o paralelismo é do próprio GitHub.

**Rode em background, nunca em primeiro plano.** Uma spec leva minutos; uma ferramenta com timeout curto mata o comando no meio — e o custo já foi pago.

**Ao falhar, a pergunta é sempre a mesma:** *isto é específico desta Feature, ou vai acontecer com todas?* Leia o log (`gh run view <id> --log-failed | tail -40`) ou o erro da CLI antes de qualquer outra coisa. Onde a falha aconteceu já indica a resposta:

- **Na canária** — trate como sistêmico até prova em contrário e **não dispare as trilhas**. Credencial, permissão, publicação e configuração falham assim.
- **Numa trilha, com a canária tendo passado** — quase sempre pontual. As outras trilhas seguem; não as interrompa para investigar uma.

**`error_max_turns` é o caso pontual mais comum** — o modelo gasta o teto de turnos explorando o repositório e não chega a escrever. A própria CLI classifica: se as chamadas de ferramenta são **distintas**, foi exploração (varia entre execuções) e **repetir no mesmo modelo costuma bastar**; se elas **se repetem**, é loop degenerado e repetir só paga a mesma perambulação de novo. Só nesse segundo caso entram trocar de modelo ou subir `maxTurns` — e essas são decisões do usuário, porque custam mais caro. O teto vive no frontmatter do prompt da CLI, não no `.spec-wave.json`.

Diga ao usuário o que encontrou e o que recomenda, em vez de tentar contornar sozinho: várias saídas possíveis (mudar o modo, mexer em proteção de branch, trocar credencial) são decisões dele.

## Fase 2 — Validar estrutura

Barato e determinístico, então roda em todas antes da revisão cara.

**Não use `spec-wave validate` aqui:** ele valida spec **e** plan juntos, e nesta altura o `plan.md` não existe — reprovaria toda Feature da milestone e ainda consumiria a label `spec-wave:ready`. A conferência desta fase é de leitura.

O que olhar em cada spec:

- as seções obrigatórias estão presentes e com o nome exato. O gerador escreve seis (`Visão Geral`, `Regras de Negócio`, `Fluxos`, `Critérios de Aceite`, `Dependências`, `Requisitos Não-Funcionais`) e o `validate` mais tarde vai exigir três delas **byte a byte** — `Visão Geral`, `Critérios de Aceite` e `Requisitos Não-Funcionais`. Título divergente ("encontrei X, esperava Y") se resolve renomeando, não regerando;
- nenhum sinal de corte: bloco de código não fechado, parêntese aberto na última linha. Um documento truncado passa na conferência de seções e vale menos que documento nenhum;
- conte os `[TODO: requer esclarecimento` de cada spec. O número não é defeito — é o mapa do que ficou em aberto, e vai para o relatório final.

Se uma spec estiver estruturalmente quebrada, **não reaplique `spec-wave:spec` por reflexo**: essa label **sobrescreve** o arquivo. Se o documento já foi revisado ou editado, regenerar joga fora a revisão.

## Fase 3 — Revisar conteúdo

Aqui está a maior parte do valor, e é o que distingue esta skill de rodar sete comandos em sequência. Leia `reference/revisao.md` — ele traz o método e as classes de problema que aparecem de verdade, com exemplos reais.

As specs ainda não estão na base neste ponto — cada uma vive na branch do seu PR. Leia direto de lá, sem checkout:

```bash
git fetch origin
git show origin/spec-wave/<issue>-spec:docs/features/<slug>/spec.md
```

Em resumo: leia as specs **como conjunto**, não uma a uma. Problemas de spec isolada o gerador já evita bem; o que ele não consegue ver é a relação entre documentos — regra que duas features contam de formas diferentes, dependência circular, feature que aponta para um lugar que não existe, e afirmações que a própria rodada tornou falsas.

Separe o que encontrar em duas classes, porque elas têm destinos diferentes:

- **Achado material** — muda o desenho de alguma feature, ou tem risco em produção. Vai como comentário na issue, com a regra que o originou e a decisão necessária.
- **Lacuna paramétrica** — falta um número, um prazo, um limiar. Não bloqueia; agrupe por tema no relatório final, porque doze delas costumam ser uma decisão só.

## Fase 3.5 — Auditar as dependências do conjunto

A parte determinística da Fase 3 agora é comando — rode-o sempre, porque ele olha o que ninguém olha ao ler uma spec por vez:

```bash
npx @spec-wave/cli@latest audit --milestone <nome>
```

Ele cruza as seções `# Dependências` de todas as specs (inclusive as em PR aberto) e responde três perguntas: alguma dependência declarada não rastreia a Feature nenhuma (recurso sem dono — quem cria)? Alguma bloqueante vive em milestone **posterior** à de quem depende dela, ou num ciclo A↔B? Alguma spec descreve algo que já tem caminho correspondente no código? Ele também lê `decisoes_de_modelagem` do `tech_context.yml`: entrada com `criada_por: SEM DONO` (ou sem o campo) sai como pendência — recurso compartilhado sem Feature criadora é decisão a tomar antes dos planos.

Sai com código 1 quando há achado **material** (ciclo, inversão de milestone, referência a issue inexistente) — esses entram no relatório como achados materiais, comentados nas issues DOS DOIS lados. Os avisos (bullet sem alvo, sobreposição com código) são heurísticos por construção: **confira antes de reportar** — a extração é best-effort sobre prosa, e falso positivo custa uma leitura, não uma decisão. `--json` devolve o mesmo relatório para você ramificar.

Para o julgamento semântico — a mesma regra contada de dois jeitos por duas specs — o comando tem a crítica de conjunto:

```bash
npx @spec-wave/cli@latest audit --milestone <nome> --critique
```

É **uma chamada de modelo por milestone** (não por Feature), sobre todas as specs juntas, com o prompt focado em contradição ENTRE documentos. Cada finding cita as Features envolvidas (`#412 × #415`); grave conta como material, e o `--json` traz o `critica.markdown` pronto para você comentar nas issues **dos dois lados**. Rode-a depois que o determinístico estiver limpo — pagar modelo para ouvir sobre um ciclo que o grep já acusou é desperdício. A Fase 3 continua existindo para o que nem ela pega: o julgamento sobre a fonte normativa, `reference/revisao.md`.

## Fase 4 — Mergear os PRs

A Fase 1 já abriu um PR por Feature; **não há nada a publicar**. O trabalho aqui é mergear os que a revisão aprovou.

Isso reordena as fases de propósito: a revisão da Fase 3 acontece **antes** do merge, lendo o conteúdo direto das branches, e o merge passa a ser o registro de que a revisão terminou.

Para cada PR: confira que o check obrigatório passou e mergeie. Um PR por Feature é bom para o histórico (cada spec rastreável à sua issue), então não tente consolidar num PR único — consolidar exigiria desfazer o que a ferramenta fez sozinha, sem ganho real.

Achado material **não** bloqueia o merge. A spec registra o que foi gerado a partir da fonte normativa; o achado é decisão do PO e vive na issue. Segurar o merge só deixa a spec invisível para quem precisa dela — inclusive para o `plan`, que lê da branch base.

Ao final, reconcilie o checkout com `git pull --rebase`.

## Fase 5 — Mover o board

Depois do merge, para cada Feature:

```bash
npx @spec-wave/cli@latest move <n> "📋 Spec"
```

Use o comando, não mutação manual no board — ele embute as regras do fluxo. E note que **a Etapa nunca retrocede**: uma vez movida, não volta por comando. Por isso este passo vem *depois* do merge, quando as specs de fato existem na base, e não antes.

O comando confirma a escrita lendo o board de volta e imprime a transição real — só confira o board à mão se a saída disser que a leitura de confirmação falhou.

## Fase 6 — Relatório

Entregue ao usuário, nesta ordem — do que exige decisão para o que é registro:

1. **Achados materiais**, se houver, com link do comentário em cada issue. É o que ele precisa decidir antes de gerar planos.
2. **Placar**: N/N specs na base, PRs mergeados, issues em 📋 Spec.
3. **Tabela** por Feature: issue, nome, linhas, TODOs.
4. **Lacunas paramétricas agrupadas por tema**, com a contagem.
5. **O que ficou aberto** — dependências de features sem spec, inversões de sequenciamento entre milestones, dívida operacional.

Um plano gerado sobre uma spec cuja regra vai mudar é retrabalho garantido. Se a Fase 3 produziu achados materiais, diga isso explicitamente ao recomendar o próximo passo.

## Referências

- `reference/armadilhas.md` — as armadilhas operacionais deste fluxo, cada uma com a causa e o sintoma. Leia antes da Fase 1 na primeira vez, e sempre que algo falhar de um jeito que não faz sentido.
- `reference/revisao.md` — o método da Fase 3 e as classes de problema que aparecem de verdade, com exemplos reais.

Depois desta skill, o passo natural de cada Feature é o plano técnico: skill **preparar-feature** (leva uma Feature de spec até ✅ Ready com Stories e Tasks) ou skill **plan** (só o `plan.md`).
