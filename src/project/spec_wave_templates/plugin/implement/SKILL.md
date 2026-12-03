---
name: spec-wave-implement
description: "Use para implementar trabalho do spec-wave na etapa 🚧 Desenvolvimento — uma Feature inteira (todas as Stories pendentes, em ordem de dependência), uma Story (todas as suas Tasks) ou uma Task isolada. Monta o contexto e aciona o spec-kit; se não houver spec-kit configurado, você mesmo implementa seguindo o contexto. Gatilhos: 'implementar a feature 12', 'começar a story 34', 'fazer a task 56', 'rodar o implement'. Comando LOCAL — não usa label nem Action."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Bash(gh pr *)
  - Bash(git add *)
  - Bash(git commit *)
  - Bash(git push *)
  - Bash(git checkout *)
  - Read
  - Edit
  - Write
  - Glob
  - Grep
---

# spec-wave implement — etapa 🚧 Desenvolvimento

Comando **local** (lê o `.spec-wave.json`, como o `issue`), **não** disparado por label/Action.

| Flag/Arg | Descrição |
|----------|-----------|
| `<issue>` | **Obrigatório**, posicional. Número da Feature, Story ou Task (`12` ou `#12`). |
| `--feature-dir <path>` | Caminho `docs/features/<slug>` para anexar `spec.md`/`plan.md` (sobrescreve a resolução automática). |
| `--dry-run` | Monta o contexto e imprime o comando **sem executar** e **sem escrever nada no GitHub**. |
| `--verify-commits` | Depois de executar, confere se os commits recentes trazem o trailer `Spec-Wave-Story`/`Spec-Wave-Tasks` (rastro verificável, não depende do assunto do commit). Best-effort — nunca bloqueia. |

**Pré-requisitos:** `.spec-wave.json` presente (senão → skill **setup**) e a issue ser Feature, Story ou Task. Para executar de fato, o spec-kit precisa estar configurado em `specKit.command` (no `.spec-wave.json`) ou na env `SPEC_WAVE_IMPLEMENT_CMD`.

## Como o comando se comporta por tipo

| Tipo | Comportamento |
|------|---------------|
| **Feature** | Lista as Stories (sub-issues), **ordena topologicamente** pelas dependências, **pula as já em 👀 Code Review ou além** (listadas no contexto como "não tocar") e monta **um único** contexto com todas as pendentes, cada uma com suas Tasks. Aciona o spec-kit **uma vez**. |
| **Story** | Coleta todas as Tasks (sub-issues) e aciona o spec-kit uma única vez. |
| **Task** | Só aquela task. |

**Abortos no modo Feature:** ciclo de dependências entre Stories pendentes → **exit 1** (corrija as linhas `Depende de:`; veja a skill **order**). Story pendente **sem Tasks** → aborta pedindo decomposição. Todas implementadas → encerra sem acionar o spec-kit.

**Bug** → modo próprio (RFC-004): sem tasks e sem spec/plan, o contexto impõe quatro fases — reproduzir → causa raiz → fix mínimo → teste de regressão. O `bug.md`, quando existe, entra como **hipótese a confirmar** (foi escrito por IA sem executar código), não como fato. O Bug vai sozinho para 👀 Code Review ao abrir o PR: não arrasta a Feature-pai.

Outros tipos (Spike, Epic) → o comando **recusa**.

## Passos

1. Confirme que há `.spec-wave.json` no repo.

2. **Sempre comece com `--dry-run`:**
   ```bash
   npx @spec-wave/cli@latest implement <número> --dry-run
   ```
   Inspecione: detecção do tipo, Tasks coletadas (Story) ou ordem/puladas/ciclos (Feature), e o comando do spec-kit que seria executado.

3. Mostre ao usuário o contexto montado em `.spec-wave/implement-<número>.md`. Ele inclui os comentários da issue, um **digest do código recente**, um **aviso de dependências pendentes** quando aplicável, e as instruções de execução sequencial.

4. **Se o spec-kit estiver configurado** e o usuário aprovar, rode sem `--dry-run`:
   ```bash
   npx @spec-wave/cli@latest implement <número>
   ```
   Se **não** estiver configurado, o comando só monta o contexto e mostra como configurar. Ajude a definir o template — placeholders disponíveis: `{tasksFile} {specFile} {planFile} {issue} {type} {title} {workspaceDir} {repoDirs}`. Os dois últimos são do multi-repo (RFC-005): `{workspaceDir}` é o diretório pai do hub e `{repoDirs}` lista `slug=/caminho` por repositório que a issue declara (label `repo:<slug>`) — vazio no mono-repo. Se algum repo estiver ausente, o comando avisa: rode `npx @spec-wave/cli@latest workspace prepare --issue <número>` antes.

   Use `--feature-dir docs/features/<slug>` se a resolução automática falhar e você quiser anexar `spec.md`/`plan.md`.

5. **Se você (agente) for implementar diretamente**, siga o protocolo abaixo.

6. Ao final, confirme o resultado com o usuário e oriente a revisão dos PRs.

## Protocolo de execução (obrigatório)

**Uma Task por vez.** Nunca deixe duas Tasks com Status "In Progress" ao mesmo tempo.

Para cada Task, **prefira os comandos da CLI a mutações GraphQL/`gh` manuais** — eles embutem as regras do board (Etapa nunca retrocede; uma Task In Progress por vez):

```bash
npx @spec-wave/cli@latest task start <n>   # Etapa 🚧 Desenvolvimento + Status In Progress
# ... implementa ...
npx @spec-wave/cli@latest task done <n>    # Etapa 🎉 Done + Status Done
```

**Ao concluir toda a Story:** faça o commit e mova a Story. O **assunto** do commit é livre (o que você achar mais claro), mas o **rodapé** precisa trazer o rastro exato que o contexto montado dita — `Spec-Wave-Story: #<n>` e `Spec-Wave-Tasks: #<n>, #<n>...` — copiado literalmente, sem alterar as chaves. É esse rodapé, não o assunto, que `--verify-commits` e o `merge` conferem:

```bash
npx @spec-wave/cli@latest story review <n>  # Etapa 👀 Code Review, Status Todo
```

Se abre PR e onde faz push depende do **modo de entrega** — o contexto montado já diz qual é (não adivinhe pelo tipo de issue):

- **`pr-stack`** (fluxo manual padrão): abra o **Pull Request da Story como rascunho** (`gh pr create --draft`), com `Closes #<story>` no corpo, antes de mover a Story. Numa Feature com várias Stories os PRs ficam **empilhados** (cada um baseado no anterior) — o merge é ordem-dependente; use `spec-wave merge <feature>`, nunca `--delete-branch` manual num PR da pilha. **Deixe todos em rascunho até o fim:** o rascunho é o sinal de "feature ainda em andamento" (o GitHub bloqueia o merge), e quando a última Story concluir o próprio `implement` marca todos os PRs da Feature como prontos de uma vez. **Não tire nenhum do rascunho à mão.**
- **`agent`** (rodando sob o `dev-agent`): **NÃO crie branch, NÃO abra PR** — faça só o commit e o push no branch atual. O daemon mantém um único branch (`agent/issue-<n>`) e é ele quem abre o PR ao final, para a Feature inteira. Abrir um PR por Story aqui cria um branch lateral (`agent/issue-<n>-story-<m>`) cujo trabalho não entra no PR do agente.

**A Feature só avança** para 👀 Code Review quando **TODAS** as suas Stories já estiverem lá. Enquanto houver Story pendente, deixe a Feature em 🚧 Desenvolvimento. No modo Feature isso acontece dentro da mesma execução.

**No modo Feature**, siga o contexto Story a Story, **na ordem listada**: implemente as Tasks, depois commit (+ PR só em modo `pr-stack`) + `story review`; só então passe à próxima Story.

> **Aviso de dependência pendente** no contexto (a issue depende de outra não concluída, via `Depende de: #N` ou *blocked by*) → **confirme com o usuário** antes de seguir fora de ordem.

Lembre: a **Etapa só avança**, nunca volta; o **Status** mede o progresso dentro da etapa.

## Quando não dá para implementar

| Situação | Saída |
|----------|-------|
| Feature **sem Stories** | Rode a skill **decompose** primeiro |
| **Ciclo de dependências** | Corrija as linhas `Depende de:` — veja a skill **order** |
| Issue é Spike/Epic | O comando recusa; use a skill **move** para mexer no board |
| Bug sem `bug.md` | Segue assim mesmo, com aviso — a investigação inteira fica com o executor. Para gerar o documento antes, use a skill **bug**. |
