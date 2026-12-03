---
name: spec-wave-move
description: "Use para mover qualquer item do board spec-wave — Feature, Story, Task, Bug ou RFC — para uma Etapa, quando task start|done e story review não cobrem o movimento (ex.: mover uma Feature para Homologação ou Deploy). Gatilhos: 'mover a feature 12 para homologação', 'passar para deploy', 'avançar o card'. Prefira este comando a gh api graphql manual: a Etapa nunca retrocede, e isso é regra do fluxo, não limitação."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave move — move qualquer item do board

Comando **local**:

```bash
npx @spec-wave/cli@latest move <n> <etapa> [--status <valor>]
```

| Flag/Arg | Descrição |
|----------|-----------|
| `<n>` | **Obrigatório.** Número da issue, ex.: `8` ou `#8`. |
| `<etapa>` | **Obrigatório.** Etapa de destino — com ou sem emoji, sem acento, em qualquer caixa: `"code review"`, `"Homologação"`, `"🎉 Done"`. |
| `--status <valor>` | Status no destino: `Todo`, `In Progress` ou `Done`. Default: `Todo`. |

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## Etapas válidas

```
📥 Backlog → 🐞 Triagem → 🎯 Priorizado → 📋 Spec → 📋 Plan → ✅ Ready
→ 🚧 Desenvolvimento → 👀 Code Review
→ 🧪 QA → 📋 Homologação → 🚀 Deploy → 🎉 Done
```

## Guardas embutidas

- **A Etapa nunca retrocede.** Se o item já estiver adiante, o comando informa a Etapa atual e **não faz nada**. **Não existe escape hatch** para retroceder — é a regra do fluxo.
- **Spike é recusado** — a Etapa de um Spike é movida à mão pelo usuário. Nunca a avance por conta própria.
- **Nome ambíguo é recusado** listando as candidatas (`"p"` casa com Priorizado e Plan). Seja específico.

## Passos

1. Confirme o número da issue e a Etapa de destino com o usuário.
2. Rode o comando. Passe `--status` se o item já deve entrar na etapa em andamento ou concluído.
3. Se o comando recusar por Etapa já adiante, apenas informe a Etapa atual — não tente contornar via `gh api graphql`.
4. Se recusar por ambiguidade, escolha entre as candidatas listadas e rode de novo.

## Quando a automação errou: `repair-stage`

`move` não retrocede — e isso vale inclusive quando quem errou foi a automação
(uma corrida entre workflows já pôs Stories em `🎉 Done` no instante em que
nasceram). Para esse caso existe um comando **separado**:

```bash
npx @spec-wave/cli@latest repair-stage <issues> <etapa> --yes --reason "<motivo>"
```

| Flag/Arg | Descrição |
|----------|-----------|
| `<issues>` | **Obrigatório.** Uma ou várias: `529` ou `529,530,531`. |
| `<etapa>` | **Obrigatório.** A Etapa **correta** — pode ser anterior à atual. |
| `--reason` | **Obrigatório.** Vai para o comentário de auditoria na issue. |
| `--yes` | **Obrigatório.** Confirma o reparo. |
| `--status` | Também corrige o Status. Default: não mexe. |
| `--dry-run` | Mostra o que seria reparado, sem alterar nada. |

**Nunca use este comando como atalho para o fluxo normal.** Ele existe para
desfazer erro de automação, e cada uso deixa um comentário público na issue
dizendo quem reparou, de onde para onde e por quê. Se o usuário pedir para
"voltar o card", pergunte **por que** antes: se a resposta for "mudou o escopo"
ou "o time decidiu revisar de novo", isso é fluxo, não reparo — e a resposta
certa é conversar sobre a etapa correta, não retroceder o board.

Antes de reparar, rode com `--dry-run` e mostre o resultado ao usuário.

## Quando preferir outra skill

| Caso | Skill |
|------|-------|
| Task iniciando ou concluindo | **task** (`start` / `done`) |
| Story indo para Code Review | **story** (`review`) |
| Feature avançando após todas as Stories em review, ou indo para QA/Homologação/Deploy | **move** (esta) |
| Desfazer Etapa errada gravada pela automação | **move** (esta), via `repair-stage` |
