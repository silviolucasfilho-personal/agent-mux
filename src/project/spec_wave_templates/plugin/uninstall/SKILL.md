---
name: spec-wave-uninstall
description: "Use quando o usuário quiser remover a configuração do spec-wave de um repositório: labels, arquivos .github (workflows e issue templates) e o .spec-wave.json. Gatilhos: 'remover o spec-wave', 'desinstalar spec-wave deste repo', 'limpar as labels do spec-wave'. O GitHub Project NUNCA é apagado — o usuário decide isso à mão."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave uninstall — remove a configuração

Remove labels + arquivos `.github` + `.spec-wave.json`. **NUNCA apaga o GitHub Project** — isso preserva o histórico do board de propósito.

| Flag | Descrição |
|------|-----------|
| `--repo <owner/repo>` | Repositório. Default: lê do `.spec-wave.json`. |
| `--skip-labels` | Não remove as labels. |
| `--skip-files` | Não remove os arquivos `.github`. |
| `--keep-config` | Mantém o `.spec-wave.json` local. |
| `--dry-run` | Mostra o que seria removido sem alterar nada. |
| `--yes` | Não pede confirmação. |

## Passos

1. **Confirme com o usuário.** A ação remove labels e faz **commits removendo os workflows** do repositório remoto. Deixe claro que issues e o Project permanecem.

2. **Mostre antes o que será removido:**
   ```bash
   npx @spec-wave/cli@latest uninstall --dry-run
   ```

3. Execute:
   ```bash
   npx @spec-wave/cli@latest uninstall
   ```
   A CLI pede confirmação própria. Use `--yes` **apenas** se o usuário já confirmou explicitamente.

4. **Lembre o usuário** de excluir o **GitHub Project** manualmente, se desejar — a CLI não o apaga.

## Observações

- Remover as labels não desfaz o histórico das issues; elas continuam no board com suas Etapas.
- Os documentos gerados em `docs/features/` e `docs/rfcs/` **não** são removidos.
- Para apenas atualizar uma instalação existente (em vez de removê-la), use a skill **update**.
