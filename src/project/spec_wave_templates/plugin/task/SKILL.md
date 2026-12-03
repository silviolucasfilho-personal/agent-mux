---
name: spec-wave-task
description: "Use para iniciar ou concluir uma Task do spec-wave no board: task start move para 🚧 Desenvolvimento com Status In Progress, task done move para 🎉 Done. Gatilhos: 'comecei a task 56', 'terminei a task 56', 'marcar task como feita'. Prefira sempre este comando a mexer no board via GraphQL ou gh — ele embute a regra de uma única Task In Progress por Story."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave task — transições de Task no board

Comando **local**:

```bash
npx @spec-wave/cli@latest task start <n>
npx @spec-wave/cli@latest task done <n>
```

| Arg | Descrição |
|-----|-----------|
| `<action>` | `start` → Etapa 🚧 Desenvolvimento + Status **In Progress**. `done` → Etapa 🎉 Done + Status **Done**. |
| `<n>` | Número da issue da **Task**, ex.: `12` ou `#12`. |

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## Por que usar este comando

Ele embute as regras do fluxo que uma mutação manual não tem:

- **A Etapa nunca retrocede** — se a Task já estiver adiante, só o Status é ajustado.
- **Uma única Task "In Progress" por vez** dentro da mesma Story — `start` **recusa** e aponta a Task em andamento se houver outra irmã em In Progress.

> Task **não** passa por Code Review, QA nem Homologação. O ciclo dela é só `start` → `done`.

## Passos

1. Identifique o número da Task e a ação pretendida.
2. Rode o comando.
3. Se `start` recusar por já haver uma Task irmã em In Progress, mostre ao usuário qual é e conclua-a antes (`task done <outra>`) — não contorne a regra manualmente.
4. Quando **todas** as Tasks da Story estiverem em 🎉 Done, faça commit + PR e mova a Story com a skill **story**.

Para mover um item que **não** é Task, ou para uma etapa que estes dois verbos não cobrem, use a skill **move**.
