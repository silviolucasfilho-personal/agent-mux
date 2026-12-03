---
name: spec-wave-fix-pr
description: "Use para auditar um Pull Request e corrigir os problemas encontrados — segurança, arquitetura, infraestrutura e qualidade — gerando um commit separado por fix, respondendo cada review comment com o hash do commit e postando um sumário no PR. Gatilhos: 'auditar o PR 42', 'corrigir os comentários de review', 'fix-pr 42', 'resolver os apontamentos do PR'."
allowed-tools:
  - Bash(gh pr *)
  - Bash(gh api *)
  - Bash(git add *)
  - Bash(git commit *)
  - Bash(git push *)
  - Bash(git checkout *)
  - Read
  - Edit
  - Glob
  - Grep
  - Agent
---

# spec-wave fix-pr — auditoria e correção de PR

Cada fix vira um **commit separado** no branch do PR. Cada review comment recebe uma **resposta com o hash do commit**.

**Pré-requisitos:** `.spec-wave.json` deve existir (para resolver `owner/repo`). Token com permissão de push no branch do PR.

## Passos

### 1. Resolver contexto

Leia `.spec-wave.json` para obter `owner` e `repo`. Confirme o número do PR com o usuário se não vier como argumento.

### 2. Coletar dados do PR

```bash
gh pr view <número> --json number,title,headRefName,body,changedFiles
gh pr diff <número>
gh api repos/<owner>/<repo>/pulls/<número>/comments
gh api repos/<owner>/<repo>/pulls/<número>/reviews
```

Liste todos os arquivos alterados e colete os review comments (inline) e reviews gerais.

### 3. Checkout do branch

```bash
gh pr checkout <número>
```

### 4. Varredura de problemas

Para cada categoria, leia os arquivos alterados e identifique issues:

| Categoria | O que procurar |
|-----------|----------------|
| **Segurança** | Credenciais hardcoded, secrets/API keys expostas, configs inseguras, injeção SQL/XSS |
| **Arquitetura** | Dependências circulares, exports faltando, wiring incompleto, violações de camada |
| **Infraestrutura** | OIDC mal configurado, IAM permissivo demais, Dockerfile sem usuário não-root, state remoto ausente |
| **Qualidade** | sync-over-async, validação ausente, operações não idempotentes, error handling ausente |

Se não houver review comments manuais, use um agente de review para detecção automatizada sobre o diff + arquivos alterados.

### 5. Corrigir, um commit por problema

Para cada problema: leia o arquivo (Read), aplique o fix (Edit), e commite isoladamente:

```bash
git add <arquivo>
git commit -m "fix: <problema> (issue #<N>)

<causa raiz>

Solution: <descrição do fix>"
git push
```

### 6. Responder aos review comments

Para cada comment inline:

```bash
gh api repos/<owner>/<repo>/pulls/<número>/comments/<comment-id>/replies \
  -f body="✅ **FIXED** — commit **<HASH>**

\`\`\`<linguagem>
<trecho corrigido>
\`\`\`

<explicação do fix>"
```

### 7. Sumário no PR

```bash
gh pr comment <número> --body "<sumário>"
```

Formato:

```markdown
## 🔍 PR Audit — Spec Wave

### Problemas encontrados e corrigidos

| # | Severidade | Categoria | Problema | Commit |
|---|-----------|-----------|---------|--------|
| 1 | 🔴 Critical | Segurança | Credencial hardcoded em config.js | abc1234 |
| 2 | 🟡 Medium | Qualidade | Operação não idempotente em createOrder | def5678 |

### Commits criados
- `abc1234` fix: credencial hardcoded removida (issue #1)
- `def5678` fix: idempotency key adicionada em createOrder (issue #2)

**Total:** <N> problema(s) encontrado(s) e corrigido(s).
```

## Severidade

| Nível | Critério |
|-------|----------|
| 🔴 Critical | Segurança, dados expostos, falha em produção |
| 🟠 High | Bug que afeta usuários, arquitetura quebrada |
| 🟡 Medium | Qualidade, manutenibilidade, performance |
| 🔵 Low | Estilo, naming, comentários |

## Output esperado

- Lista de issues (severidade + impacto)
- Lista de commits criados (hash + mensagem)
- Confirmação das replies postadas nos review comments
- Estado final do PR

> Reporte fielmente: se um problema foi encontrado mas **não** corrigido (fora de escopo, exige decisão do usuário), diga isso explicitamente no sumário em vez de omitir.
