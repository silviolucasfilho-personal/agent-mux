---
name: spec-wave-workflow
description: "Use quando a pergunta for sobre o fluxo spec-wave como um todo — qual é a próxima etapa de uma issue, o que cada coluna do Kanban significa, quais labels disparam quais Actions, como funciona a crítica adversarial, ou quando o usuário pedir spec-wave sem dizer qual comando. É o mapa do processo RFC-001; para executar uma ação específica, use a skill do comando correspondente (setup, issue, spec, plan, ready, decompose, run, bug, triage, implement, order, task, story, move, doctor, update, info, uninstall, rfc, fix-pr); para conduzir um trecho inteiro do fluxo de uma vez, preparar-feature (uma Feature até Ready) ou preparar-specs (as specs de uma milestone)."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Bash(gh api *)
  - Read
  - Glob
  - Grep
---

# spec-wave — mapa do fluxo

Referência do processo RFC-001. Use para orientar; para **agir**, chame a skill do comando.

> Se existir `rfc/rfc-integrate-spec-kit-into-kanban.md` no repositório, leia-o: é o processo real da equipe e vence esta referência.

## Contexto obrigatório

Leia `.spec-wave.json` na raiz do repositório (Read) antes de qualquer coisa.

- **Existe** → o repo já está configurado. Use `owner`/`repo` nos comandos `gh` e `project.url` nas referências ao board. Não repita perguntas já respondidas por esse arquivo.
- **Não existe** → o repo não foi configurado. Direcione para a skill **setup** e pare.

Toda a CLI é invocada como `npx @spec-wave/cli@latest <comando>`.

## Regras fundamentais

1. **Nunca escreva `spec.md` ou `plan.md` à mão.** Quem gera é o spec-wave — e ele roda de **dois modos**, com o mesmo resultado:
   - **Action:** aplique a label de gatilho (`spec-wave:spec`, `spec-wave:plan`, `spec-wave:decompose`);
   - **Local:** `npx @spec-wave/cli@latest generate-spec|generate-plan|decompose --issue-number <n>` na sua sessão.

   O modo é detectado pelo ambiente (`GITHUB_ACTIONS`), sem flag. Os dois geram, abrem um **Pull Request** com o documento, comentam na issue e sincronizam o board — o board é a fonte de verdade independentemente de onde rodou. Local exige a chave de IA no seu ambiente e um `.spec-wave.json`. Exceção à regra: revisar/melhorar um documento já gerado.
2. **Nunca crie Story ou Task avulsa.** Elas nascem do `decompose`, já em **✅ Ready** e vinculadas ao pai. Criadas à mão caem em 📥 Backlog e **não aparecem em tela nenhuma** da UI (o inbox do PM lista Features, a tela do Dev lê 🚧 Desenvolvimento, a fila do TL lê ✅ Ready).
3. **Nunca use `gh issue create`** para work items — não adiciona ao Project, a issue fica sem Etapa e some das telas. Use `npx @spec-wave/cli@latest issue`.
4. **A Etapa só avança, nunca retrocede.** O campo **Status** (Todo / In Progress / Done) mede o progresso *dentro* da Etapa e reinicia a cada avanço. Prefira `move`, `task start|done` e `story review` a mutações GraphQL manuais — os comandos embutem essas regras.

## Fluxo Kanban

```
📥 Backlog → 🐞 Triagem → 🎯 Priorizado → 📋 Spec → 📋 Plan → ✅ Ready
→ 🚧 Desenvolvimento → 👀 Code Review
→ 🧪 QA → 📋 Homologação → 🚀 Deploy → 🎉 Done
```

Cada artefato percorre só um trecho — e **nasce numa Etapa diferente**:

| Artefato | Nasce em | Percorre | Observações |
|----------|----------|----------|-------------|
| **Initiative / Epic** | 📥 Backlog | — | Agrupadores; acompanham os filhos. |
| **Feature** | 📥 Backlog | 🎯 Priorizado → 📋 Spec → 📋 Plan → ✅ Ready → 🚧 Desenvolvimento → 👀 Code Review → 🧪 QA → 📋 Homologação → 🚀 Deploy → 🎉 Done | Fica parada em ✅ Ready esperando um dev. Só avança para Code Review quando **TODAS** as Stories já estiverem lá. |
| **Story** | **✅ Ready** (via `decompose-apply`) | 🚧 Desenvolvimento → 👀 Code Review → 🧪 QA → 📋 Homologação → 🎉 Done | Nunca nasce em Backlog. |
| **Task** | **✅ Ready** (via `decompose-apply`) | 🚧 Desenvolvimento → 🎉 Done | Não passa por Code Review, QA nem Homologação. |
| **RFC** | 📥 Backlog | decompõe direto em **Tasks** | Não usa spec/plan. |
| **Bug** | **🐞 Triagem** (reportado) ou **✅ Ready** (achado em QA/UAT/review) | ✅ Ready → 🚧 Desenvolvimento → 👀 Code Review → 🧪 QA → 🚀 Deploy → 🎉 Done | Não passa por Priorizado, Spec, Plan nem Homologação. Bug P0 nasce direto em ✅ Ready. |
| **Spike** | 📥 Backlog | **movido só à mão pelo usuário** | Nunca avance a Etapa de um Spike por conta própria. |

## Labels

**Gatilho** (você pode aplicar):

| Label | Dispara | Resultado |
|-------|---------|-----------|
| `spec-wave:spec` | `generate-spec.yml` | `spec.md` — especificação funcional (1º) |
| `spec-wave:plan` | `generate-plan.yml` | `plan.md` — plano técnico (2º, usa a spec) |
| `spec-wave:ready` | `validate.yml` | valida os dois documentos |
| `spec-wave:decompose` | `decompose.yml` | gera ou **re-critica** o rascunho `decomposition.md`. **Não cria issue nenhuma.** |
| `spec-wave:decompose-apply` | `decompose.yml` (modo aplicação) | cria as Stories/Tasks a partir do rascunho revisado |

**Estado** (gravadas pelas automações — **não** as adicione):

- `spec-wave:decompose-ready` → rascunho passou pela crítica, espera revisão humana
- `spec-wave:critique-failed` → contradições **graves**; **bloqueia** o `ready` até ser removida
- `spec-wave:needs-human` → a crítica reprovou N vezes (default 3); **para o fluxo**
- `spec-wave:decomposed` → guard de idempotência; o `decompose` pula enquanto existir

**Modificadora** (você pode aplicar):

- `spec-wave:model:<apelido>` → força um modelo **naquela execução**, resolvido por `ai.modelAliases` no `.spec-wave.json`. Duas dessas na mesma issue = ambíguo, nenhuma vale.

## Crítica adversarial (comentário 🔎)

Depois do `generate-plan` e **antes** de qualquer issue nascer no `decompose`, um segundo agente audita o artefato procurando contradições com a spec, o plan e o `tech_context`. A saída é validada por schema (`severity` só aceita `grave` ou `menor`); payload fora do contrato **falha alto**.

**A remediação depende de ONDE reprovou — são superfícies diferentes:**

| Reprovou depois de | O que corrigir | Como retomar |
|--------------------|----------------|--------------|
| `generate-plan` | `plan.md` (ou a `spec.md` que o embasa) | corrija/regere → remova `critique-failed` → reaplique `spec-wave:ready` |
| `decompose` | **`decomposition.md`** — os achados citam `Story N` / `Task N.M`, títulos **desse arquivo** | edite no Pull Request → remova `critique-failed` → reaplique `spec-wave:decompose` (critica o arquivo como está, sem regerar) |

> ⚠️ No `decompose` os achados são sobre as **Stories propostas**, não sobre o `plan.md`. Corrigir o plan não muda o rascunho já gravado.

- Grave no `decompose` → **nada é criado** e o Action **falha (exit 1)**.
- Menor → não bloqueia; trate como revisão de qualidade.
- **Escalada:** tentativa 2 usa `ai.escalationModel`. Ao atingir `ai.maxCritiqueAttempts` (default 3), aplica `needs-human` e **para**. Para retomar, remova **as duas** labels.
- Crítica limpa remove `critique-failed` e zera o contador.

## Modelo de IA (`ai` no `.spec-wave.json`)

```json
{
  "ai": {
    "provider": "anthropic",
    "model": "claude-sonnet-4-6",
    "models": { "plan": "claude-opus-4-1", "critique": "claude-opus-4-1" },
    "escalationModel": "claude-opus-5",
    "maxCritiqueAttempts": 3,
    "modelAliases": { "opus": "claude-opus-5" },
    "maxTokens": 32768,
    "maxTokensByAction": { "spec": 49152 }
  }
}
```

**Precedência:** `SPEC_WAVE_MODEL` (env) → label `spec-wave:model:<apelido>` → escalada da crítica → `ai.models[ação]` → `ai.model` → default do provider.

**Teto de saída:** quando a saída não cabe, a geração **FALHA e nada é gravado** (um documento cortado passaria na validação de seções e valeria menos que documento nenhum). Saídas: aumentar `ai.maxTokens` ou reduzir o corpo da issue. Modelos com raciocínio gastam parte do teto pensando.

## Arquivos gerados

```
docs/
  features/<slug>/
    spec.md            ← spec-wave:spec (1º)
    plan.md            ← spec-wave:plan (2º)
    decomposition.md   ← spec-wave:decompose (3º) — rascunho REVISÁVEL;
                          as issues só nascem com spec-wave:decompose-apply
  rfcs/<slug>/
    decomposition.md   ← mesmo papel, com "## Task N" (RFC não usa spec/plan)
```

O slug vem do **título**: `[FEATURE] Cadastro de Pedidos com PIX` → `cadastro-de-pedidos-com-pix`.

> ⚠️ Renomear a Feature entre o rascunho e o apply muda o diretório e órfã o `decomposition.md` — o apply reclama que não achou o rascunho.

## Roteamento

| O usuário quer | Skill |
|----------------|-------|
| configurar o repo | `setup` |
| ver se está configurado | `info` |
| diagnosticar erro / 404 ao criar issue | `doctor` |
| atualizar skill/config/workflows | `update` |
| criar Initiative/Epic/Feature/Bug/Spike/RFC | `issue` |
| gerar a especificação funcional | `spec` |
| gerar o plano técnico | `plan` |
| validar spec+plan | `ready` |
| quebrar em Stories/Tasks | `decompose` |
| levar uma Feature da spec até ✅ Ready, de ponta a ponta | `preparar-feature` |
| gerar as specs de uma milestone inteira | `preparar-specs` |
| rodar o fluxo localmente / desarmar os workflows | `run` |
| registrar ou corrigir um Bug | `bug` |
| triar um Bug | `triage` |
| implementar | `implement` |
| ver ordem das Stories | `order` |
| mover Task | `task` |
| mandar Story para review | `story` |
| mover qualquer item | `move` |
| escrever um RFC | `rfc` |
| auditar e corrigir um PR | `fix-pr` |
| remover a configuração | `uninstall` |
