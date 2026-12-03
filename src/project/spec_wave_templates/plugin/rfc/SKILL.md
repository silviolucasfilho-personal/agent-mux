---
name: spec-wave-rfc
description: "Use para escrever um documento RFC de processo seguindo a estrutura do RFC-001 do spec-wave e registrá-lo como issue no board. Gatilhos: 'escrever um RFC', 'documentar esse processo como RFC', 'criar um RFC sobre X'. RFC não usa spec nem plan — depois de escrito, ele decompõe direto em Tasks (skill decompose)."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
  - Write
  - Glob
---

# spec-wave rfc — documento de processo

RFCs são escritos em **português do Brasil** e vivem em `rfc/`.

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**. Se já existirem RFCs em `rfc/`, leia um deles antes de escrever — o estilo da equipe vence este template.

## Passos

1. **Entreviste o usuário** sobre: objetivo, problema atual, solução proposta, princípios, stakeholders afetados. Não invente contexto organizacional.

2. **Escreva o RFC** com estas seções:

   1. Objetivo
   2. Princípios
   3. Papéis e Responsabilidades
   4. Estrutura de Trabalho
   5. Fluxo de Trabalho
   6. Automação
   7. Métricas
   8. Riscos e Mitigações

3. **Salve** com Write em `rfc/rfc-<slug-do-tópico>.md`.

4. **Crie a issue de RFC no board** — use a CLI, não `gh issue create` (que não adiciona ao Project):
   ```bash
   npx @spec-wave/cli@latest issue --type rfc \
     --title "<título sem prefixo>" \
     --body "<resumo + link para rfc/rfc-<slug>.md>"
   ```
   A issue nasce em **📥 Backlog**.

5. **Próximo passo:** um RFC **não** usa `spec.md` nem `plan.md`. Quando a descrição estiver completa, ele decompõe **direto em Tasks** — use a skill **decompose**, que grava o rascunho em `docs/rfcs/<slug>/decomposition.md`.

## Cuidados

- Peça confirmação do rascunho antes de gravar: o usuário conhece papéis, times e restrições que o repositório não revela.
- Se o repositório já tiver um RFC sobre o mesmo assunto, proponha **emendar** o existente em vez de criar um concorrente.
