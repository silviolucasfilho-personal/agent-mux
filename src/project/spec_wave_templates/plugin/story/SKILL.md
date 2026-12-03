---
name: spec-wave-story
description: "Use para mandar uma Story do spec-wave para 👀 Code Review depois de implementar todas as suas Tasks e abrir o PR. Gatilhos: 'terminei a story 34', 'mandar a story para review', 'story pronta para code review'. Prefira este comando a mutações GraphQL manuais no board."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh pr *)
  - Read
---

# spec-wave story — move a Story para Code Review

Comando **local**:

```bash
npx @spec-wave/cli@latest story review <n>
```

| Arg | Descrição |
|-----|-----------|
| `<action>` | `review` — única ação hoje. |
| `<n>` | Número da issue da **Story**, ex.: `12` ou `#12`. |

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## O que ele faz

Avança a Story para a Etapa **👀 Code Review** com Status **Todo** — o Status reinicia ao trocar de etapa.

Mesma guarda do `task`: a **Etapa nunca retrocede**. Se a Story já estiver em Code Review ou adiante, o comando apenas informa a Etapa atual.

## Quando usar

No fim da implementação de uma Story, **depois** de:

1. Todas as Tasks da Story em 🎉 Done (skill **task**)
2. Commit feito
3. PR aberto

Só então:

```bash
npx @spec-wave/cli@latest story review <n>
```

## Depois

A **Feature** só avança para 👀 Code Review quando **TODAS** as suas Stories já estiverem lá. Enquanto houver Story pendente, a Feature fica em 🚧 Desenvolvimento — não a mova antes.

Para mover a Feature (ou qualquer item) quando chegar a hora, use a skill **move**.
