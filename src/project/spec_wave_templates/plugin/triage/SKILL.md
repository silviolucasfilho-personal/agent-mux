---
name: spec-wave-triage
description: "Use para dar o desfecho da triagem de um Bug do spec-wave: aceitar para a fila técnica, rejeitar, ou marcar como duplicata. Gatilhos: 'aceitar o bug 42', 'rejeitar esse bug', 'marcar como duplicata da 17', 'triar os bugs'. Só vale para issues do tipo Bug."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Read
---

# spec-wave triage — o desfecho da triagem

A triagem decide **uma** coisa: isto vira trabalho, e com que urgência? Daí as três saídas — e nenhuma delas ser "editar". Corrigir o relato é conversa na issue.

```bash
npx @spec-wave/cli@latest triage accept 42
npx @spec-wave/cli@latest triage accept 42 --severity P1
npx @spec-wave/cli@latest triage reject 42 --reason "comportamento esperado, documentado em X"
npx @spec-wave/cli@latest triage duplicate 42 --of 17
```

| Ação | Efeito |
|---|---|
| `accept` | → **✅ Ready** (fila técnica), label `spec-wave:triaged`. `--severity` reclassifica **trocando** a label, nunca acumulando. |
| `reject` | Fecha a issue com `spec-wave:wont-fix`. **`--reason` é obrigatório.** |
| `duplicate` | Fecha com `spec-wave:duplicate` e comenta **nas duas** issues. **`--of` é obrigatório.** |

> `reject` e `duplicate` **não mexem na Etapa**. Ela nunca retrocede, e um bug rejeitado não avançou para lugar nenhum — quem o tira das filas é o estado `closed` da issue.

## O portão de aceite

| Severidade | Exige `bug.md` validado? |
|---|---|
| **P0 / P1** | Não — esperar o documento custa mais que investigar durante a correção. |
| **P2 / P3** | **Sim** (`spec-wave:bug-approved`). Um bug sem causa raiz investigada empurra a investigação para o dev, e é aí que "corrigir o sintoma" acontece. |

`spec-wave:critique-failed` e `spec-wave:needs-human` bloqueiam **qualquer** severidade, P0 inclusive: aceitar um bug cujo documento foi reprovado é exatamente o que o portão existe para evitar.

## Se o aceite for recusado

O comando diz qual portão barrou. Os caminhos:

- **Falta o `bug.md`** → skill **bug** (aplica `spec-wave:bug`), depois `spec-wave:ready` para validar. Ou `--severity P1`, se for de fato urgente — mas isso é reclassificar o defeito, não contornar o portão.
- **`spec-wave:critique-failed`** → corrija o `bug.md`, commite, remova a label.
- **`spec-wave:needs-human`** → uma pessoa precisa revisar antes de remover.

## Criar um Bug

```bash
npx @spec-wave/cli@latest bug --title "Duplicidade de pedidos no PIX" --parent 17 --priority P2
```

Nasce em **🐞 Triagem** — ou direto em **✅ Ready** se for **P0**.
