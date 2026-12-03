---
name: spec-wave-merge
description: "Use para mergear os PRs empilhados das Stories de uma Feature do spec-wave, na ordem das dependências, movendo o board até 🧪 QA. Gatilhos: 'mergeia os PRs da feature 12', 'integra as stories', 'os PRs estão revisados, pode mergear', 'qual a ordem de merge?'. Use DEPOIS da revisão humana (PRs marcados como prontos). NÃO mergeie PRs de pilha à mão com --delete-branch — é o que fecha o PR dependente."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh pr *)
  - Read
---

# spec-wave merge — o passo final, na ordem certa

Comando **local** (dentro do Actions o merge é decisão humana):

```bash
npx @spec-wave/cli@latest merge <feature>              # mostra o plano e para
npx @spec-wave/cli@latest merge <feature> --yes        # executa
npx @spec-wave/cli@latest merge <feature> --keep-branches
```

O `implement` empilha os PRs de propósito (cada Story revisável sozinha, diff limpo), mas a pilha torna o merge **ordem-dependente e frágil**: `--delete-branch` no primeiro PR fecha o segundo sem volta. Este comando encapsula a sequência segura — para cada PR na ordem topológica: reaponta a base para a default, mergeia com **merge commit**, atualiza o board (`code-review` + `qa` — merge move até 🧪 QA) e **só no fim** apaga as branches.

## O que saber antes de rodar

- **Sem `--yes` nada é mergeado** — a saída é o plano: a fila na ordem, qual base será reapontada, o que já está mergeado.
- O **plano** calcula a ordem pelas fontes locais (dependency-map.json/decomposition.md/corpo — barato); a **execução com `--yes` reconsulta tudo FRESCO da API**, incluindo o blocked_by nativo: merge de pilha é irreversível e não decide com cache.
- **PR em rascunho bloqueia o plano inteiro** — e é assim que se sabe que a feature ainda está em desenvolvimento. Quem tira do rascunho é o `implement`, quando a **última** Story da Feature entra em Code Review: aí todos os PRs da Feature ficam prontos de uma vez. Um PR ainda em rascunho aqui significa que a Feature não terminou (ou que o desrascunho falhou e avisou) — o `merge` não marca por você, de propósito.
- **Rodar de novo retoma.** PR mergeado sai do plano sozinho; uma falha no meio (check pendente, conflito) para a fila com as branches dos dependentes intactas.
- **PRs empilhados são achados pelo corpo** quando preciso: o GitHub só registra o vínculo nativo (`closedByPullRequestsReferences`) quando a base do PR é a default — numa pilha, só o PR de baixo. Para Stories sem vínculo nativo, o comando parseia o `Closes #N` do corpo dos PRs abertos (mesma régua do code-review). Garanta que cada PR da pilha tem `Closes #<story>` no corpo.
- **Multi-repo (RFC-005): a pilha é POR REPOSITÓRIO.** Uma Story que declara N repos (labels `repo:<slug>`) tem N PRs — um por repositório, cada um com `Closes <owner>/<hub>#<story>` no corpo — e isso não é ambíguo; ambíguo é mais de um PR aberto no **mesmo** repositório. O comando lista os PRs abertos do hub e de cada repo de código da Feature, reaponta a base para a default **daquele** repo, mergeia lá, apaga a branch lá e move o board com `--pr-repo`. A head de um PR só é base válida no mesmo repositório (Story 1 no `api` e Story 2 no `web` são duas raízes). Entre o primeiro e o último PR de uma Story cross-repo existe uma janela em que `api` já mergeou e `web` não — aceita conscientemente (§3.4); uma falha no meio para a fila e rodar de novo retoma.
- Story **sem PR** vira aviso, não bloqueio — mas se um PR da fila depende do código dela, o merge leva esse código junto; confira antes de confirmar.
- Cada PR da fila é conferido contra o trailer `Spec-Wave-Story: #<n>` (rastro do `implement`, best-effort — nunca bloqueia): PR sem nenhum commit com o trailer certo vira aviso, vale conferir se é mesmo o trabalho daquela Story antes de mergear.

## Passos

1. Confirme que os PRs da Feature foram revisados e estão fora do rascunho — o `implement` já os marca ao concluir a última Story. Se algum continua em rascunho, confira se a Feature terminou mesmo antes de marcar à mão (`gh pr ready <n>`).
2. Rode sem `--yes` e apresente o plano ao usuário — ordem, retargets, avisos.
3. Com o ok, rode com `--yes`.
4. Confira o desfecho na saída: N PRs mergeados, board em 🧪 QA (o próprio comando confirma as escritas do board; se algum falhar, ele indica o `run --pr` de reparo).
