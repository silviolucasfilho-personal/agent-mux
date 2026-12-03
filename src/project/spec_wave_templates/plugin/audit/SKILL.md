---
name: spec-wave-audit
description: "Use para auditar as specs de uma milestone COMO CONJUNTO, depois de geradas: dependência que ninguém cria, bloqueante em milestone posterior, ciclo entre Features, sobreposição com código já existente — e, com --critique, contradições semânticas entre as specs. Gatilhos: 'audita as specs da v06', 'as dependências da milestone fecham?', 'tem contradição entre as specs?', 'roda a auditoria antes dos planos'. NÃO use para criticar um documento de uma Feature — isso é o passo critique do fluxo normal."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Bash(gh issue *)
  - Read
---

# spec-wave audit — o olhar de conjunto da milestone

Comando **local**:

```bash
npx @spec-wave/cli@latest audit --milestone <nome>              # determinístico
npx @spec-wave/cli@latest audit --milestone <nome> --critique   # + crítica de conjunto (paga UMA chamada de modelo)
npx @spec-wave/cli@latest audit --milestone <nome> --json       # o relatório para ramificar
```

A crítica do fluxo normal audita cada documento contra os insumos da **mesma** Feature; este comando cruza as specs da milestone **entre si** — é onde vivem os defeitos que cada spec, sozinha, não mostra.

## O que a saída traz

- O **grafo de dependências entre Features**, extraído da seção de Dependências (heading `#`/`##`/`###` começando com "Dependências" — aceita sufixo, ex.: "Dependências e Premissas") por `#N`, slug e título (best-effort sobre prosa). Uma linha `Grafo: N/M Feature(s) com arestas legíveis (...)` sempre abre os avisos — cobertura baixa é sinal de que a auditoria não leu quase nada, mesmo quando não há achado material
- **Materiais** (exit 1): ciclo entre Features, bloqueante em milestone **posterior** à de quem depende dela, referência a issue inexistente
- **Avisos**: dependência que não rastreia a Feature nenhuma (recurso sem dono — quem cria?), seção com prosa que não resolveu a NENHUMA Feature (`#123 ⟨sem arestas legíveis⟩` no grafo — distinto de uma seção que diz "Nenhuma" de propósito), sobreposição do slug com caminhos do código, decisão de modelagem do `tech_context.yml` com `criada_por: SEM DONO`, spec ausente, spec não verificável agora (rede/permissão — não é ausência), ou spec fora do template (sem a seção de Dependências)
- Com `--critique`: os **findings da crítica de conjunto** — uma chamada de modelo sobre todas as specs juntas, procurando a mesma regra contada de dois jeitos. Cada finding cita as Features envolvidas (`#412 × #415`); grave conta como material

## Passos

1. Rode depois que as specs da milestone existirem (geradas ou em PR — as quatro camadas entram), tipicamente como Fase 3.5 da skill **preparar-specs**.
2. **Confira os avisos heurísticos antes de reportar** — a extração é sobre prosa livre; falso positivo custa uma leitura, não uma decisão.
3. Achado material é decisão de PO: comente nas issues **dos dois lados**, apontando uma para a outra, e resolva antes de gerar os planos.
4. `--critique` paga modelo — em rodadas repetidas, rode o determinístico primeiro e a crítica só quando o conjunto estabilizar.
