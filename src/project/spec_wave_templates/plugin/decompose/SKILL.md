---
name: spec-wave-decompose
description: "Use para quebrar uma Feature em Stories+Tasks, ou um RFC em Tasks, no spec-wave. São DUAS etapas com um rascunho revisável no meio: spec-wave:decompose gera/critica o decomposition.md sem criar nada, e spec-wave:decompose-apply cria as issues a partir do rascunho aprovado. Gatilhos: 'decompor a feature 12', 'gerar as stories', 'quebrar em tasks', 'aplicar a decomposição', 'o decompose falhou na crítica'. Também cobre re-decompose e o guard de idempotência."
allowed-tools:
  - Bash(gh issue *)
  - Bash(npx @spec-wave/cli@latest *)
  - Read
  - Edit
  - Write
---

# spec-wave decompose — decomposição em duas etapas

Aplica-se a **dois tipos**:

- **Feature** → **Stories** (cada uma com suas **Tasks**), a partir de `spec.md` + `plan.md`
- **RFC** → **Tasks diretamente** (sem Stories), a partir da descrição

Para qualquer outro tipo (Spike, Bug, Story, Task…) o Action **recusa** e comenta.

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## O modelo mental

```
spec-wave:decompose
  ├─ decomposition.md ausente  → gera via IA → abre Pull Request → critica
  └─ decomposition.md presente → critica o arquivo COMO ESTÁ (preserva suas edições)
       ├─ grave  → +critique-failed, comentário citando Story N / Task N.M, exit 1
       └─ limpo  → +decompose-ready, comentário "revise e aplique"

spec-wave:decompose-apply
  └─ lê decomposition.md → cria Stories/Tasks → board → +decomposed
     (sem nova crítica: aplicar a label É a aprovação humana)
```

## Passos

1. **Pré-requisito.** Feature: confirme que está em **✅ Ready** (spec e plan validados — skill **ready**). RFC: basta a descrição estar completa.

2. **Etapa 1 — gerar o rascunho**, no modo que preferir (mesmo resultado; o modo é detectado pelo ambiente):
   ```bash
   # local — resultado nesta sessão
   npx @spec-wave/cli@latest decompose --issue-number <número>
   # ou Action — assíncrono
   gh issue edit <número> --add-label "spec-wave:decompose"
   ```
   Informe: "Rascunho iniciado — vai abrir um Pull Request com o `decomposition.md` e passar pela crítica. **Nenhuma issue é criada nesta etapa.**"

3. **Leia o resultado** quando o Action terminar:

   | Label resultante | O que fazer |
   |------------------|-------------|
   | `spec-wave:decompose-ready` | Passou na crítica. **Leia o `decomposition.md`** e mostre ao usuário o que será criado (Stories, Tasks, dependências). Ofereça editar antes de aplicar. |
   | `spec-wave:critique-failed` | O Action **falhou (exit 1)** e nada foi criado. Os achados citam `Story N` / `Task N.M`. **Corrija o `decomposition.md`** — não o `plan.md` — **no Pull Request** e reaplique `spec-wave:decompose` (o arquivo é criticado como está, sem ser regerado, venha ele do PR ou da base). |
   | `spec-wave:needs-human` | A crítica esgotou as tentativas. **Pare** e envolva o usuário: as duas labels precisam sair à mão. |

4. **Etapa 2 — aplicar o rascunho aprovado**, só depois da revisão:
   ```bash
   # local
   npx @spec-wave/cli@latest decompose --issue-number <número> --apply
   # ou Action
   gh issue edit <número> --add-label "spec-wave:decompose-apply"
   ```
   Aplicar essa label **é** a aprovação humana — não há nova crítica.

5. Após a aplicação, as issues filhas aparecem como comentário na issue pai. Pai e filhas entram no board em **✅ Ready** (Status Todo; a Etapa nunca retrocede — itens já adiante não são tocados). As Stories trazem `Depende de: #N` — use a skill **order** para ver a ordem de execução. Se a issue pai tiver **milestone**, as filhas nascem nele (a entrega da Story pertence à release da Feature); sem milestone no pai, nascem sem.

6. A issue recebe `spec-wave:decomposed` (guard de idempotência): rodar de novo **não** duplica as issues.

> **Nunca pule a etapa 1** aplicando `spec-wave:decompose-apply` direto — sem `decomposition.md` o Action falha pedindo o rascunho.

## O arquivo `decomposition.md`

Fica em `docs/features/<slug>/decomposition.md` (Feature) ou `docs/rfcs/<slug>/decomposition.md` (RFC):

```markdown
# Decomposição — [FEATURE] Cadastro de Pedidos
<!-- spec-wave:decomposition v1 issue=360 kind=stories -->

## Story 1 — visualizar meus pedidos

**User story:** Como cliente, quero visualizar meus pedidos, para acompanhar entregas
**Depende de:** —

Descrição complementar (contexto, critérios de aceite).

### Task 1.1 — criar endpoint GET /pedidos

Corpo técnico.
```

**Ao editar à mão:**

- a **posição** manda, não o número escrito — inserir uma Story no meio sem renumerar funciona
- `**Depende de:**` aceita **irmãs** (`Story 1, Story 3`, 1-based, só para trás — apontar para si mesma ou para frente é **erro**, não filtro silencioso) e **issues de outras Features** (`#412`, que precisam JÁ existir); as duas formas convivem na mesma linha (`Story 1, #412`), e `—` significa nenhuma
- `**Repos:** api, web` (opcional, **só no multi-repo** — RFC-005): os slugs de `repositories[]` do `.spec-wave.json` do hub que a Story toca. No apply viram labels `repo:<slug>` na Story **e nas Tasks**; slug que o hub não conhece reprova o rascunho **antes** de criar qualquer issue. Sem a linha, nenhum repo é declarado (mono-repo)
- o corpo aceita markdown livre (`## Backend`, cercas de código) — só `## Story N` e `### Task N.M` são estrutura
- **para gerar outro rascunho do zero:** feche o Pull Request e apague a branch `spec-wave/<n>-decompose` (ou apague o arquivo, se já foi mergeado) e reaplique `spec-wave:decompose`

> ⚠️ O slug vem do **título**. Renomear a Feature entre o rascunho e o apply muda o diretório e órfã o `decomposition.md` — o apply reclama que não achou o rascunho.

## Guard de idempotência (`spec-wave:decomposed`)

O evento `labeled` pode redisparar (re-add da label, retry de runner). Para não duplicar issues, o `decompose` **pula** quando a issue já tem `spec-wave:decomposed` **ou** já tem sub-issues do tipo-alvo (`[STORY]` para Feature, `[TASK]` para RFC). A label é gravada ao **aplicar**. Os workflows ainda usam `concurrency` por issue.

A `spec-wave:decompose-ready` **não** entra nesse guard — é estado de rascunho pendente, não de decomposição feita.

**Para forçar um re-decompose:**

```bash
gh issue edit <n> --remove-label "spec-wave:decomposed"
```
Depois **apague/feche as sub-issues antigas** (senão a detecção por sub-issues pula de novo), apague o `decomposition.md` se quiser um rascunho novo, e re-adicione `spec-wave:decompose`.

## Dependências entre Stories

O `decompose` grava `Depende de: #N, #M` no corpo das Stories e cria a relação nativa *blocked by* — para irmãs e para as issues de outras Features referenciadas com `#N` no rascunho (a issue precisa existir: o apply reprova o rascunho ANTES de criar qualquer coisa se não conseguir lê-la). Isso alimenta as skills **order** e **implement**. **Não apague essa linha** ao editar o corpo de uma Story; para mudar dependências, edite a linha (e/ou a relação *blocked by*).
