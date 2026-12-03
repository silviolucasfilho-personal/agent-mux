---
name: spec-wave-order
description: "Use para descobrir em que ordem as Stories de uma Feature do spec-wave devem ser implementadas, segundo as dependências declaradas (Depende de: #N e a relação nativa blocked by). Também detecta ciclos de dependência e Stories fora de ordem. Gatilhos: 'qual story implementar primeiro', 'ordem das stories da feature 12', 'tem ciclo de dependência?'. Use antes da skill implement."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave order — ordem topológica das Stories

Comando **local**:

```bash
npx @spec-wave/cli@latest order <feature>            # uma Feature
npx @spec-wave/cli@latest order                      # o mapa de todas as Features com trabalho
npx @spec-wave/cli@latest order --milestone v04      # só as Features da milestone
npx @spec-wave/cli@latest order --json               # contrato estável p/ scripts e agentes
npx @spec-wave/cli@latest order <feature> --sync     # blocked_by da API → doc + dependency-map.json
```

| Arg/Flag | Descrição |
|-----|-----------|
| `<feature>` | Número da issue da **Feature**, ex.: `12` ou `#12`. Posicional, **opcional**. |
| `--milestone <ref>` | Filtra o mapa sem argumento pelas Features da milestone (número ou título). |
| `--json` | Saída JSON estável (sem ANSI) — **prefira-a para consumo programático**, em vez de parsear o texto. |
| `--remote` | Une também o blocked_by da API (1 chamada por Story) — pega arestas criadas SÓ pela UI. |
| `--refresh` | Ignora o cache local e reconsulta a API. |
| `--sync` | Reescreve as linhas `Depende de:` do decomposition.md e regenera o `dependency-map.json` a partir do estado VIVO (body ∪ blocked_by), com commit local. |

**De onde vem a informação (e por que é barato):** as arestas saem de fontes **locais** — o
`docs/features/<slug>/dependency-map.json` (escrito pelo `decompose --apply`), o
`decomposition.md` aplicado e as linhas `Depende de:` do corpo — zero chamada por Story. A
Etapa vem de **um** snapshot do board, cacheado por `cache.ttlSec` (default 600s; env
`SPEC_WAVE_CACHE_TTL`; `0` desliga) com a idade sempre impressa. Um `blocked_by` criado só
pela UI não está nas fontes locais: a saída avisa, e `--remote`/`--sync` o incluem.

**Sem argumento**, o conjunto vem do **board** (não dos arquivos): todas as Features abertas fora de 🎉 Done, com as Stories de todas num **grafo só** e a Feature de cada uma ao lado. É o modo para responder "por onde os devs pegam agora" quando o trabalho está espalhado por várias Features — nesse escopo, dependência entre Features deixa de ser "externa" e entra na ordenação.

**Contexto:** leia `.spec-wave.json` (Read). Ausente → skill **setup**.

## O que a saída traz

- As Stories da Feature em **ordem topológica** pelas dependências — dependency-map.json ∪ decomposition.md ∪ linha `Depende de: #N` do corpo (e, com `--remote`, a relação nativa *blocked by*)
- A **Etapa atual** de cada Story no board
- Avisos de **ciclo de dependência** — essas Stories ficam **fora da ordem**; corrija as linhas `Depende de:`
- Avisos de **dependência fora de ordem** — Story já em 🚧 Desenvolvimento ou além dependendo de outra que não está em 🎉 Done (no modo de uma Feature, também quando a bloqueadora é de **outra** Feature e continua aberta)
- Avisos de **milestone divergente** (modo de uma Feature) — Story sem milestone, ou em milestone diferente do da Feature. É a outra órfã do pós-apply, além de `Etapa: —`: a Story some de toda visão de release e ninguém percebe. Sem milestone na Feature, nada é comparado
- **Bloqueadas por fora desta Feature** (modo de uma Feature) — dependências `#N` que não entram na ordenação porque a Story bloqueadora não está no conjunto, com o estado de cada uma. No modo sem argumento essa seção lista só o que ficou fora do board (Story concluída, Feature em Done, outro board)

## Passos

1. Rode o comando para a Feature — ou **sem argumento** quando a pergunta for sobre a onda inteira, não sobre uma Feature.
2. Apresente a ordem ao usuário, marcando o que já está concluído e o que está pendente.
3. **Se houver ciclo**, isso é bloqueante para a skill **implement** no modo Feature (o comando aborta com exit 1). Ajude a quebrar o ciclo editando as linhas `Depende de:` nos corpos das Stories.
4. **Se houver dependência fora de ordem**, aponte o risco ao usuário antes de seguir.
5. Se o usuário criou/removeu `blocked_by` **pela UI do GitHub**, rode `order <feature> --sync` para gravar isso nos artefatos — as consultas seguintes voltam a ser locais.
6. Com a ordem clara, siga para a skill **implement**.
