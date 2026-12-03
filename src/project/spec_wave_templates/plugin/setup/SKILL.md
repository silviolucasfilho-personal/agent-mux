---
name: spec-wave-setup
description: "Use quando o usuário quiser configurar o spec-wave num repositório GitHub pela primeira vez — criar o GitHub Project (Projects v2), as labels de gatilho, os workflows de Action, os issue templates e o .spec-wave.json. Gatilhos: 'configurar spec-wave', 'inicializar spec-wave', 'rodar o init', 'setup do board'. Não use para atualizar uma instalação existente (skill update) nem para diagnosticar (skill doctor)."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh repo view *)
  - Bash(gh auth status)
  - Read
  - Write
---

# spec-wave setup — configura o repositório

Você dirige o `init` **com flags**. Nunca rode `npx @spec-wave/cli@latest init` sem `--repo`: sem ele a CLI abre um wizard interativo (`@clack/prompts`) que você **não consegue dirigir**.

## Flags do `init`

| Flag | Tipo | Descrição |
|------|------|-----------|
| `--repo <owner/repo>` | string | Repositório alvo. **Passe SEMPRE.** |
| `--project-title <title>` | string | Nome do Project. Default: `<repo> — Spec Wave`. |
| `--provider <provider>` | string | `anthropic` ou `openrouter`. |
| `--model <model>` | string | Modelo dos workflows (ex.: `anthropic/claude-3.7-sonnet`). |
| `--skip-project` | flag | Pula a criação do Project (re-rodar quando já existe). |
| `--skip-labels` | flag | Pula as labels. |
| `--skip-files` | flag | Pula workflows + issue templates. |
| `--dry-run` | flag | Simula sem alterar nada. |
| `--role <hub\|code>` | string | Papel do repo no Project (RFC-005). Default `hub`. |
| `--hub <owner/repo>` | string | Só com `--role code`: o hub a que este repo de código pertence. |

### Repositório de código (multi-repo, RFC-005)

Um Project tem **um** hub (issues, docs, labels, Project, workflows do fluxo) e N repos de código, onde só acontecem branch e PR. Para vincular um repo de código:

```bash
npx @spec-wave/cli@latest init --role code --repo <owner/api> --hub <owner/hub>
```

Isso grava **só** dois despachantes (`code-review.yml`, `qa.yml`, que avisam o hub por `repository_dispatch`) e um `.spec-wave.json` com `role: "code"` e `hub`. Nada de labels, Project, issue templates ou secret de IA. Depois: o secret `SPEC_WAVE_HUB_TOKEN` no repo de código (token com escrita em Contents no hub), `spec-wave update` no hub (instala o `pr-events.yml`), e o registro do vínculo **no hub**:

```bash
npx @spec-wave/cli@latest repo link <slug> <owner/api>    # dentro do hub
npx @spec-wave/cli@latest repo list
```

`repo link` grava `{ slug, owner, repo }` em `repositories[]` do `.spec-wave.json` local do hub (commite depois — os workflows leem a branch default) e cria a label `repo:<slug>`. Slug em `[a-z0-9-]`, até 39 caracteres, **imutável** depois do primeiro vínculo; `repo unlink <slug>` remove a entrada sem tocar nas labels já aplicadas. Os PRs do repo de código vinculam a Story com `Closes <owner>/<hub>#<n>`.

### Autenticação dos workflows: GitHub App ou PATs

Os workflows precisam de um token que atravesse repositórios e mexa no Project. Dois modos, e o `doctor` diz qual está em uso:

- **GitHub App da organização** (preferido): secrets `SPEC_WAVE_APP_ID` e `SPEC_WAVE_APP_PRIVATE_KEY` (PEM completo) no hub **e** nos repos de código, com a App instalada em todos eles. Permissões mínimas para os workflows: Issues RW, Contents RW, Pull requests RW, Metadata R, Projects (org) RW. Se a App também for usada para rodar `init`/`update` (token `ghs_` gravando `.github/workflows/` pela Contents API), acrescente **Workflows: write** — sem ela o GitHub responde 422 "refusing to allow a GitHub App to create or update workflow … without workflows permission". Cada workflow gera um token por run (`actions/create-github-app-token`) — quem sai da org não derruba o fluxo, e `GH_PR_TOKEN` deixa de ser necessário (PR aberto por App dispara workflows).
- **PATs** (modo original): `GH_PROJECT_TOKEN` (escopos `repo` + `project`), `GH_PR_TOKEN` quando a org proíbe o `GITHUB_TOKEN` de abrir PR, e `SPEC_WAVE_HUB_TOKEN` no repo de código. Com a App configurada, esses viram fallback.

`init` e `doctor` aceitam token de instalação de App (`ghs_…`) — sem escopos legíveis, a verificação é funcional (acesso ao repo e ao Project).

### Rodando a CLI empacotada (bundle)

Quem roda o `init` a partir de um bundle (a Lambda do portal leva a CLI empacotada com esbuild, porque o pacote instalado puxa ~200 MB de OpenTelemetry) tem dois escapes, e **só** precisa deles — não são configuração de usuário:

- `SPEC_WAVE_TEMPLATES_DIR`: raiz dos templates (`src/templates`), no lugar do caminho relativo ao módulo. Copie a pasta para onde quiser e aponte a env.
- `SPEC_WAVE_CLI_VERSION`: a versão que vai no `{{CLI_VERSION}}` dos workflows e no `.spec-wave.json`, sem ler o `package.json`.

Sem essas envs nada muda (instalação normal por `npm install -g`). Com elas, o bundle não precisa reproduzir a árvore do pacote.

## Passos

1. **Já configurado?** Leia `.spec-wave.json` (Read) ou rode `npx @spec-wave/cli@latest info`. Se existir, mostre `project.url` e `version` e **confirme com o usuário** antes de reconfigurar.

2. **Descubra o repositório alvo:**
   ```bash
   gh repo view --json nameWithOwner -q .nameWithOwner
   ```
   Confirme com o usuário. Sem remote, pergunte o `owner/repo`.

3. **Título do Project:** ofereça o default `<repo> — Spec Wave` e aceite-o se não houver preferência.

4. **Cheque o auth:** `gh auth status`. Faltando os escopos `project,repo,workflow`, oriente o usuário a rodar **ele mesmo** (comando interativo — sugira o prefixo `!`):
   ```
   !gh auth refresh --scopes project,repo,workflow
   ```

5. **(Opcional) Pré-visualize:**
   ```bash
   npx @spec-wave/cli@latest init --repo <owner/repo> --dry-run
   ```

6. **Execute:**
   ```bash
   npx @spec-wave/cli@latest init --repo <owner/repo> --project-title "<título>"
   ```
   Use `--skip-project` / `--skip-labels` / `--skip-files` **apenas** para re-rodar uma fase que falhou antes.

7. O `init` cria o Project, as labels, os workflows, um **scaffold de `.github/config/tech_context.yml`** (só se ainda não existir) e grava o `.spec-wave.json`. Oriente o usuário a fazer `git pull` para trazer os arquivos ao checkout local.

8. **Adapte o `tech_context.yml`** — o scaffold vem com dados de exemplo e a qualidade do `plan.md` depende dele. Ofereça ajustá-lo agora; o passo a passo está na skill **plan** (`reference/tech-context.md`).

9. **Secret de IA:** instrua a adicionar em Settings → Secrets → Actions a credencial do provider escolhido: `ANTHROPIC_API_KEY` (Anthropic), `CLAUDE_CODE_OAUTH_TOKEN` (assinatura Claude Pro/Max — gere com `claude setup-token`) ou `OPENROUTER_API_KEY` (OpenRouter).

10. **Próximo passo:** criar a primeira Feature — skill **issue**.

## Depois

Rode a skill **doctor** para confirmar auth, escopos, config de IA e workflows antes de começar a trabalhar.
