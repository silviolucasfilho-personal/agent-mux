---
name: spec-wave-preparar-feature
description: "Use para conduzir uma Feature do spec-wave pelo trecho que vai da spec pronta até ✅ Ready com as Stories e Tasks criadas no board: gera o plan.md, trata a crítica adversarial, valida, move a etapa, decompõe e confere o resultado. Gatilhos: 'gerar o plano', 'preparar a feature 12', 'deixar pronta para o dev', 'levar até ready', 'decompor a feature', 'roda o plan da #12'. Use mesmo quando o usuário nomear só um passo — os passos têm armadilhas encadeadas que só fazem sentido tratadas juntas. Para as specs de uma milestone inteira use preparar-specs; para um passo isolado e sem supervisão, as skills plan, ready ou decompose."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Bash(gh pr *)
  - Bash(gh api *)
  - Bash(git *)
  - Read
  - Edit
  - Glob
  - Grep
---

# Preparar Feature — de `spec.md` até ✅ Ready

Conduz uma issue `[FEATURE]` pelo trecho do fluxo que vai da spec pronta até as Stories e Tasks criadas e visíveis no board.

O valor desta skill não está em executar os passos — isso é fácil. Está em **saber o que verificar depois de cada um**. O fluxo tem pontos onde ele para em silêncio, e cada um já custou horas quando passou despercebido. Se você seguir só a sequência feliz, vai reportar sucesso sobre um estado quebrado.

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## O ciclo, e por que ele não é uma sequência de comandos

Cada passo publica o documento num **Pull Request próprio** (`spec-wave/<issue>-<doc>`), e o passo seguinte **lê da branch base**. O merge não é arrumação — é pré-requisito:

```
run --dry-run  →  run --yes  →  PR do documento  →  revisar  →  merge  →  git pull  →  próximo passo
```

Pular o merge não dá erro confuso: o `run` para e explica (`⛔ pr-pending`). Mas se você tentar contornar com `--step`, aí sim regenera por cima da revisão em curso e paga o modelo de novo.

**Nada é gravado no seu checkout.** Não crie branch para "trabalhar nela", não commite documento à mão, não abra PR no fim — a CLI já faz tudo isso, uma vez por documento.

## Modos de supervisão

O padrão **para nos dois portões de julgamento** e pede aprovação: depois da crítica do plano, e antes do `decompose-apply`. Foi exatamente ali que a supervisão humana pegou defeitos reais — um plano que afirmava "esta feature não cria tabela" e trazia um `CREATE TABLE` logo abaixo, e uma task de E2E numa Story que não declarava depender do backend. A crítica automática passou pelos dois.

Se o usuário pedir para você analisar e corrigir sozinho, siga — mas **leia cada artefato mesmo assim**. Não parar não é o mesmo que não olhar: corrija, siga, e registre no relatório final o que mudou e por quê.

## Antes de começar

Verifique tudo isto e **pare com um diagnóstico** se algo falhar:

```bash
npx @spec-wave/cli@latest --version                          # >= 0.27.0
npx @spec-wave/cli@latest mode                               # actions ou local?
gh issue view <n> --json labels,title -q '{t:.title,l:[.labels[].name]}'
npx @spec-wave/cli@latest doctor
```

**O modo decide como você aciona cada passo**, e os dois são legítimos:

| Modo | Aciona com | Observação |
|---|---|---|
| `actions` | a label (`spec-wave:plan`, `:ready`, `:decompose`…) | roda no CI |
| `local` | `npx @spec-wave/cli@latest run <n>` | **não aplique label**: dispararia o Action e o passo rodaria duas vezes |

Se o repositório está em `local`, aplicar uma label não gera nada — o job é pulado pelo `if: vars.SPEC_WAVE_EXECUTION != 'local'` e o run aparece verde e `skipped`, sem erro e sem documento. É o sintoma mais silencioso do fluxo. O caminho contrário também engana: em `actions`, o `run` não recusa, apenas avisa.

Pare também se houver `spec-wave:critique-failed` ou `spec-wave:needs-human` — são portões humanos abertos de uma rodada anterior, e avançar por cima deles descarta a razão pela qual alguém parou.

O slug vem do título da issue. Confirme olhando `docs/features/`, não deduza.

### Onde começar depende do que já existe

Não assuma que a Feature chega do zero — outra pessoa pode ter avançado antes de você. O `run --dry-run` responde isso sozinho, e é sempre o primeiro comando:

```bash
npx @spec-wave/cli@latest run <n> --dry-run
```

Ele diz o passo pendente e o motivo, olhando o disco, a branch base **e** as branches de artefato. **Se `plan.md` já existe, nunca force `--step plan`** — ele regera o documento do zero e descarta o que houver, inclusive revisão manual. Para corrigir um plano existente, `--step critique`.

Leia também o último comentário 🔎 da issue; o marcador `<!-- spec-wave:critique kind=plan verdict=limpa -->` no topo diz o veredito sem você ter que interpretar o texto:

```bash
gh issue view <n> --comments --json comments -q '.comments[-1].body' | head -20
```

Um caso que o marcador revela: um `plan.md` gerado por um backend sem suporte a saída estruturada sai completo, mas a crítica aborta — e o comentário registra que o documento **não foi auditado**. Plano nunca auditado indo para `ready` é o sucesso aparente sobre estado não verificado que esta skill existe para evitar.

### Os portões do `run`

O `run` explica e para, saindo com código 2. Não force sem entender:

| Portão | O que significa |
|---|---|
| `trigger-pending` | label de gatilho na issue. Em modo local ela é resíduo: **remova-a** em vez de usar `--force`, para a issue não mentir sobre o estado |
| `pr-pending` | o documento está num PR aberto. Revise e mergeie — regerar descarta a revisão |
| `branch-without-pr` | o commit passou e o PR não nasceu. Rode `doctor`: quase sempre é a opção de organização ou o `GH_PR_TOKEN` |
| `stale-checkout` | o documento já está publicado na base e não no seu clone. `git pull` |
| `needs-confirmation` | o passo cria issues. Revise o rascunho e confirme com `--apply` |
| `inconsistent-state` | uma label afirma um documento que não existe — o título mudou depois de gerar? |

### O modelo

Para forçar um modelo num passo, aplique `spec-wave:model:<apelido>` — os apelidos válidos são os de `ai.modelAliases` no `.spec-wave.json`, e só esses. Um apelido que aponta para um modelo que o provider configurado não serve falha no passo, não na label.

Confirme no log que o override pegou: `modelo: ... (origem: label)`.

> **Uma lição que sobrevive à troca de provider:** quando um passo estoura o teto de turnos sem gerar nada, **troque o modelo antes de mexer no contexto**. Enxugar o `tech_context` em 14% não destravou nada, porque a entrada eram ~20k tokens; trocar o modelo entregou plano + crítica em minutos.

---

## 1 · Gerar o plano

```bash
npx @spec-wave/cli@latest run <n> --dry-run
npx @spec-wave/cli@latest run <n> --yes
```

O `generate-plan` já critica o resultado ao final, no mesmo passo. O documento sai num PR.

Antes deste passo, garanta que `.github/config/tech_context.yml` está **commitado e na base** — o passo lê o arquivo do repositório, não do seu disco.

---

## 2 · Tratar a crítica adversarial

**Leia `reference/critica.md` antes de corrigir qualquer coisa.** Ele traz o que a crítica erra, como distinguir falso positivo de defeito real, e quando parar de iterar — é a parte desta skill que mais economiza tempo.

O essencial:

- **Confira o finding contra o arquivo antes de corrigir.** Cite o trecho que confirma ou refuta. É o que distingue "corrigi o que a IA mandou" de "verifiquei e o problema existe".
- **Reaplique a crítica depois de editar**, mesmo com veredito `limpa` — ela é não-determinística, e a segunda passada costuma pegar a correção incompleta.
- **Corrigir o documento à mão não é desvio** — é o que o fluxo pede quando a crítica reprova. Edite **no PR**, onde as edições são preservadas.

Para recriticar sem regerar:

```bash
npx @spec-wave/cli@latest run <n> --yes --step critique
```

**`--step critique`, nunca `--step plan`.** O segundo regera o plano do zero e joga fora a correção — é o erro que faz o ciclo não convergir.

Se aparecer `spec-wave:needs-human`, a crítica esgotou as tentativas. Pare e envolva o usuário — a label precisa sair à mão.

**Mergeie o PR do plano antes de seguir.** O `validate` lê da base.

---

## 3 · Validar

```bash
npx @spec-wave/cli@latest run <n> --yes    # validate
```

Roda em segundos e **não usa IA**. Confere as seções obrigatórias de `spec.md` e `plan.md` e aplica `spec-wave:plan-approved`.

### O validate NÃO move a etapa

Primeiro ponto de parada silenciosa: a Feature passa na validação e **continua na etapa em que estava** — invisível na fila do TL, que lê `✅ Ready`. Nada no fluxo a move; o selo `plan-approved` é uma label, não uma coluna.

```bash
npx @spec-wave/cli@latest move <n> "ready"
```

O comando confirma a escrita lendo o board de volta e imprime a transição real (`✅ Ready → 🧪 QA`) — se a saída disser "leitura de confirmação falhou", aí sim confira o board à mão.

---

## 4 · Decompor — o rascunho

```bash
npx @spec-wave/cli@latest run <n> --yes    # decompose
```

Gera `docs/features/<slug>/decomposition.md` e o critica. **Nenhuma issue é criada nesta etapa** — é de propósito, para haver um artefato revisável antes do irreversível.

**Leia o rascunho e revise de verdade.** A crítica olha contradição com spec/plan; ela **não olha coerência do grafo de dependências**. O que vale conferir:

- as linhas `**Depende de:**` refletem o que cada Story realmente precisa;
- **nenhuma task de teste depende de coisa que a Story dela não declara** — já apareceu uma task pedindo E2E numa Story que declarava depender só da fundação; pelo grafo, ela rodaria antes de o backend existir e falharia;
- identificadores com a grafia do domínio e sem acento, se essa for a convenção do repositório;
- **nada contradiz as correções que você fez no `plan.md`** — isso precisa ser verificado, não presumido.

Ao apresentar, mostre o grafo de dependências e a contagem de Stories/Tasks — é o que permite ao usuário julgar em segundos.

Para corrigir, edite o `decomposition.md` **no PR** e reaplique `--step decompose`: o arquivo é criticado **como está**, não regerado. Recritique depois de editar mesmo que a passada anterior tenha vindo limpa.

Se reprovar aqui, a superfície a corrigir é o **`decomposition.md`** — os achados citam `Story N` / `Task N.M`, que são títulos daquele arquivo. Confundir com o `plan.md` trava o ciclo.

**Mas verifique se o defeito nasce no plano.** Já aconteceu de um achado apontar a `Task 4.1` com a causa no `plan.md`. Corrigir só o rascunho deixaria os dois divergentes, e a próxima geração traria o defeito de volta. Quando o achado descrever uma decisão técnica (e não um recorte de escopo), corrija nos dois.

**Pare aqui e peça aprovação**, salvo instrução explícita em contrário. E mergeie o PR do rascunho: o apply lê da base.

---

## 5 · Aplicar

```bash
npx @spec-wave/cli@latest run <n> --yes --apply
```

**Isto é a aprovação humana** — não há nova crítica depois. É o passo mais caro de reverter: cria dezenas de issues, e desfazer exige fechar todas e remover `spec-wave:decomposed` à mão.

### Sempre rode o detector depois

```bash
npx @spec-wave/cli@latest order <n>
```

Se aparecer **`Etapa: —`** nas Stories, o apply falhou no board **e saiu com sucesso** — o passo fica verde. As issues nascem sem etapa nenhuma, que é pior que Backlog: invisíveis em toda tela que filtra por etapa. A causa conhecida é o `GH_PROJECT_TOKEN` sem permissão de Projects na organização; o log mostra `Could not resolve to a node with the global id of 'PVT_...'`.

O detector também avisa **milestone divergente** — Story sem milestone ou em milestone diferente do da Feature. É o mesmo modo de falha em outro eixo: a issue nasce fora de toda visão de release e o passo sai verde. O reparo é na issue (`gh issue edit <n> --milestone "<título>"`); o `move` não cobre milestone.

O `order` só enxerga **Stories**. Confira as **Tasks por amostragem**, nas duas pontas da faixa de numeração criada.

**Reparo**, uma issue por vez (cobre Etapa + Status, não o Work Item Type):

```bash
npx @spec-wave/cli@latest move <numero> "ready"
```

---

## Relatório final

Termine com o estado real, não com "concluído". O usuário precisa saber se pode mandar alguém pegar a Feature:

```
## <Feature> (#N) — <etapa atual>

<grafo de dependências das Stories, com os números criados>

| | |
|---|---|
| Documentos | spec.md · plan.md · decomposition.md |
| Sub-issues | N Stories + M Tasks, todas em <etapa> |
| PRs        | <os PRs de documento, e se foram mergeados> |

### Correções aplicadas
<o que você mudou no plan.md ou no decomposition.md, e por quê>

### O que ainda bloqueia a implementação
<ver abaixo>
```

### Verifique antes de dizer "pronta para o dev"

Três coisas que o fluxo não checa e que já impediram a implementação de começar:

1. **`specKit.command` configurado** no `.spec-wave.json` (ou a env `SPEC_WAVE_IMPLEMENT_CMD`). Sem isso o `implement` monta o contexto e para, sem acionar agente nenhum — o agente lê `.spec-wave/implement-<n>.md` e implementa direto. O `spec-wave dev-agent` **exige** essa configuração. O `doctor` reporta.
2. **As dependências externas existem.** O `order` só enxerga as Stories filhas — ele não sabe que a spec declarou *outra Feature* como bloqueante. Leia a seção Dependências da `spec.md` e cheque se aquelas Features têm ao menos spec. Já aconteceu de duas bloqueantes não terem nem spec: as Stories de UI escreviam em arquivos de um wizard inexistente, enquanto as de backend podiam começar. Diga quais Stories dão para pegar hoje e quais não.
3. **O `GH_PROJECT_TOKEN` funciona**, senão `code-review.yml` e `qa.yml` também vão falhar em mover cards durante a implementação, provavelmente em silêncio. O `doctor` verifica a **presença** do secret, nunca a validade — um token presente e sem permissão passa despercebido.
