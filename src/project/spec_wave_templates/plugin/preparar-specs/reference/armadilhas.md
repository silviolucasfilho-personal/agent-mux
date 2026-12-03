# Armadilhas operacionais deste fluxo

Cada item aqui custou uma investigação real. A causa vem junto porque o sintoma, sozinho,
costuma apontar para o lugar errado.

## Índice

1. Token do `gh` inválido no ambiente
2. `gh issue edit --add-label` falha com 503
3. A API do GitHub devolve 503 intermitente
4. Working tree compartilhado com outros agentes
5. Label de gatilho grudada impede o retry
6. `spec-wave:spec` sobrescreve spec revisada
7. `spec-wave update` reescreve os workflows
8. Runs `skipped` são normais — não são falha
9. `conclusion` vazia não é conclusão
10. Geração leva minutos — não rode em primeiro plano
11. Run interrompido deixa lock órfão
12. O documento foi gerado e o PR não nasceu

---

## 1. Token do `gh` inválido no ambiente

**Sintoma:** `gh` falha com erro de autenticação, ou enxerga o repositório errado.

**Causa:** a variável `GH_TOKEN` do ambiente pode estar inválida ou pertencer a uma conta
sem acesso à organização, enquanto o keyring tem a conta certa.

**Como resolver:** exporte o token da conta correta antes dos comandos:

```bash
export GH_TOKEN=$(env -u GH_TOKEN gh auth token -u <conta-com-acesso>)
```

O `env -u GH_TOKEN` é necessário porque o `gh auth token` também consulta a variável
inválida se ela estiver setada.

A CLI tem a saída própria dela para o mesmo problema, que não depende do shell:
`spec-wave --account <login> <comando>`, ou `"github": { "account": "<login>" }` no
`.spec-wave.json`. Fora do CI, a conta declarada vence a variável de ambiente.

## 2. `gh issue edit --add-label` falha com 503

**Sintoma:** o comando falha repetidamente, e parece que o gatilho não existe.

**Causa:** esse subcomando passa pelo GraphQL, que pode estar degradado enquanto o REST
funciona normalmente.

**Alternativa que funciona:**

```bash
gh api -X POST repos/<owner>/<repo>/issues/<n>/labels -f "labels[]=spec-wave:spec"
```

## 3. A API do GitHub devolve 503 intermitente

**Sintoma:** comandos falham de forma aleatória e passam na tentativa seguinte.

**Como lidar:** envolva as chamadas em retry (3–5 tentativas com pausa) e **verifique o
resultado real**, não o código de saída isolado. Um `gh` que devolve string vazia sem erro
é indistinguível de "não encontrei nada" se você não conferir.

## 4. Working tree compartilhado com outros agentes

**Sintoma:** arquivos modificados que você não criou; branch diferente da esperada.

**Causa:** outros processos (dev-agents, outras sessões) usam o mesmo checkout e trocam de
branch sem aviso.

**Regra:** nunca `checkout`, `stash` ou `reset` sem antes conferir `git branch --show-current`
e `git status --short`. A geração em si não disputa o checkout — ela publica por API, sem
tocar em disco —, mas tudo que você fizer à mão disputa.

Se precisar mesmo de uma branch checada — por exemplo, para editar arquivos de um PR já
aberto — use um worktree temporário fora do repositório, e remova depois:

```bash
git worktree add /tmp/<dir> <branch>
# ... edições, commit, push ...
git worktree remove --force /tmp/<dir> && git worktree prune
```

## 5. Label de gatilho grudada impede o retry

**Sintoma:** reaplicar a label não dispara nada; ou o `run` local recusa executar com
`⛔ trigger-pending`.

**Causa:** o evento `issues: [labeled]` não redispara com a label já presente, e o `run`
recusa rodar com gatilho pendente — a label significa "Action em execução", ou uma que
falhou e a deixou para trás.

**Como resolver:** remover e reaplicar. No modo local, onde nenhuma Action está rodando, a
label é resíduo: **remova-a em vez de usar `--force`**, para a issue não mentir sobre o
estado.

```bash
gh api -X DELETE "repos/<owner>/<repo>/issues/<n>/labels/spec-wave:spec"
```

Nem sempre a label fica: em algumas falhas a CLI a remove sozinha no início do run.
Confira issue a issue em vez de supor — o `preflight` já lista as pendentes.

## 6. `spec-wave:spec` sobrescreve spec revisada

A label **regenera** o documento do zero. Se a spec já foi revisada, editada à mão ou
corrigida, reaplicar joga tudo fora para consertar o que muitas vezes é uma frase.

Para correção pontual em documento já gerado, a edição direta é permitida **quando o
usuário pede explicitamente** — e só nesse caso. Edite no PR: as edições são preservadas.

## 7. `spec-wave update` reescreve os workflows

O `update` compara os workflows com os templates da CLI e sobrescreve os divergentes. Toda
customização local neles é perdida no bump, silenciosamente, e o sintoma só aparece na
próxima geração.

Se o repositório tem workflows customizados de propósito, rode `update --skip-repo`, ou
reaplique a customização antes de commitar o bump. Confirme depois:

```bash
git show origin/main:.github/workflows/generate-spec.yml | grep <marca-da-customizacao>
```

## 8. Runs `skipped` são normais — não são falha

O evento `issues: [labeled]` dispara **todos** os workflows que escutam labels; cada um se
filtra pelo próprio `if:`. Ver `generate-plan` e `decompose` como `skipped` depois de
aplicar `spec-wave:spec` é o comportamento correto, não um problema.

O mesmo vale para o repositório em modo `local`: todo job carrega
`if: vars.SPEC_WAVE_EXECUTION != 'local'`, então o run aparece verde e `skipped`, sem erro
e sem documento. Se você aplicou uma label e nada aconteceu, confira o modo antes de
procurar defeito: `npx @spec-wave/cli@latest mode`.

Ao procurar o run que interessa, filtre pelo workflow **e** pelo título da issue.

## 9. `conclusion` vazia não é conclusão

O `gh run list` devolve `conclusion` como **string vazia** — não `null` — enquanto o run
está em andamento. Um filtro `select(.conclusion != null)` deixa passar runs que ainda
estão rodando, e você conclui cedo demais que tudo terminou.

Filtre por `.status == "completed"` **e** `conclusion` não-vazia.

## 10. Geração leva minutos — não rode em primeiro plano

Uma spec é uma chamada de modelo gerando um documento longo: leva minutos. Rodar no
primeiro plano de uma ferramenta com timeout curto faz o comando morrer no meio — e o custo
já foi pago.

Rode em background, ou com timeout generoso (10 min por Feature). Numa milestone grande em
modo local isso passa de uma hora em série; combine com o usuário antes de começar.

## 11. Run interrompido deixa lock órfão

**Sintoma:** `Já existe um 'spec-wave run' para <n> (pid NNNN, desde ...)` e a geração é
recusada, mesmo não havendo nada rodando.

**Causa:** o `run` grava `.git/spec-wave/run-<n>.lock` para impedir duas execuções na mesma
issue. Um run morto por timeout ou Ctrl-C não tem chance de limpar o próprio lock.

**Como resolver — confirmando antes:** o lock guarda o pid, então dá para verificar se o
processo realmente morreu em vez de apagar no escuro:

```bash
cat .git/spec-wave/run-<n>.lock          # {"pid":NNNN,"startedAt":"..."}
ps -p NNNN >/dev/null && echo VIVO || echo morto
rm .git/spec-wave/run-<n>.lock           # só se morto
```

O cuidado importa quando você rodou várias Features: pode haver um lock órfão e outro de um
run **em andamento** ao lado. Apagar o lock errado põe dois `run` na mesma issue.

A boa notícia é que a interrupção em si é limpa — o documento não é publicado pela metade.
Confirme com a ausência de PR novo antes de rerodar.

## 12. O documento foi gerado e o PR não nasceu

**Sintoma:** o passo termina, o commit existe na branch `spec-wave/<n>-<doc>` — e nenhum PR
aparece. O documento fica numa branch que ninguém está olhando, e a próxima execução, se
ninguém perceber, **regera por cima**.

**Causa:** a publicação precisa de `pull-requests: write` **e** de a organização permitir
que Actions abram PRs. A segunda parte é a traiçoeira: *"Allow GitHub Actions to create and
approve pull requests"* (Settings → Actions → General) vem desligada por padrão em muitas
organizações, e o erro não se parece com falta de permissão.

**Como resolver:** ligar a opção, ou definir um PAT no secret `GH_PR_TOKEN`. O `preflight`
e o `doctor` verificam os dois; o estado `⚠ em branch sem PR` no inventário é exatamente
este caso.

Não se aplica ao modo `local`, onde o token é o seu.

---

## Nota histórica: o regime anterior à 0.27.0

Até a 0.26.0 a geração publicava com `commit` + `pull --rebase` + `push` **na branch
default**, a partir do checkout. Duas armadilhas vinham daí e **não valem mais**:

- **push rejeitado com `GH013`** em repositório que exige PR — a falha vinha *depois* de o
  modelo ter gerado o documento, e o conteúdo se perdia com o runner;
- **working tree sujo quebrava toda geração local**, porque qualquer arquivo modificado
  travava o `pull --rebase`.

Hoje a publicação é por API, em branch própria por documento, sem tocar no checkout. Se o
`preflight` apontar uma CLI antiga fixada nos workflows, as duas voltam a valer — e a
saída é `npx @spec-wave/cli@latest update --branch`.
