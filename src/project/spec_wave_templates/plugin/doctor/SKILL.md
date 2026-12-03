---
name: spec-wave-doctor
description: "Use como PRIMEIRO passo de troubleshooting do spec-wave: erro 404 ao criar issues, comando falhando sem motivo claro, board com colunas estranhas, Action que não roda, dúvida sobre token/escopos ou sobre qual modelo de IA está configurado. Também no início de uma sessão de trabalho. Gatilhos: 'spec-wave está com erro', 'não consigo criar issue', 'diagnosticar spec-wave', 'rodar o doctor'. Prefira esta skill a depurar gh api na mão."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh auth status)
  - Read
---

# spec-wave doctor — preflight de auth e configuração

Comando **local**:

```bash
npx @spec-wave/cli@latest doctor
npx @spec-wave/cli@latest doctor --deep   # confere também as Tasks de cada decomposição
```

## O que ele checa

- **Token GitHub** e a fonte dele
- **Cota da API (GraphQL)**: pontos restantes e horário do reset — medido de graça (a consulta não custa pontos) e usado pelos checks abaixo para decidir se cabem no orçamento
- **Escopos** (`repo`, `project`, `workflow`), com degradação para checks funcionais em fine-grained PATs
- **Conta ativa do `gh`** vs. o owner do repositório
- **`.spec-wave.json`**: campos presentes e sincronia com o Project real
- **Acesso ao repositório**
- **Configuração de IA**: provider, modelo, `ai.models`, escalada da crítica, apelidos de modelo, teto de saída e os secrets do Actions
- **Higiene do board e das labels**: colunas fora do fluxo canônico, labels `spec-wave:*` descontinuadas ou ausentes
- **Decomposições aplicadas**: `decomposition.md` × issues reais. Por padrão confere só até o nível de Story (1 chamada por Feature); `--deep` desce até as Tasks (1 chamada a mais por Story) — mais completo, mais caro. Se a cota estiver baixa, o check é pulado com a causa explícita em vez de estourar em silêncio.
- **spec-kit**: `specKit.command` / env `SPEC_WAVE_IMPLEMENT_CMD` — se ausente, sugere exemplos por agente (Claude Code, opencode, Codex, Copilot CLI, Kiro CLI, Qwen Code)
- **Workflows**: presença + **versão da CLI fixada** (não `@latest`)

## Como ler a saída

| Símbolo | Significado |
|---------|-------------|
| `✓` | ok |
| `✗` | problema confirmado |
| `!` | não verificável (best-effort — falha de rede nunca derruba o doctor) |

**Exit 1** se houver algum `✗`.

## Passos

1. Rode o comando.
2. Para cada `✗`, explique a causa ao usuário e proponha a correção concreta:
   - escopo faltando → o usuário roda `!gh auth refresh --scopes project,repo,workflow` (interativo, ele executa)
   - `.spec-wave.json` dessincronizado → `npx @spec-wave/cli@latest refresh --config`
   - workflows/labels divergentes → skill **update**
   - secret de IA ausente → Settings → Secrets → Actions (`ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN` ou `OPENROUTER_API_KEY`, conforme o provider)
   - modo de execução divergente (config diz `local` e a variável `SPEC_WAVE_EXECUTION` não está setada, ou vice-versa) → `npx @spec-wave/cli@latest mode local|actions` — veja a skill **run**
   - `specKit.command` ausente → configure antes de usar a skill **implement**
3. Trate `!` como "não deu para verificar", não como falha.
4. Se tudo passar e o problema original persistir, aí sim investigue a superfície específica (Action, issue, board).

> **404 ao criar issues** é o caso clássico: quase sempre token sem acesso ao repo/org — e o doctor aponta exatamente isso.
