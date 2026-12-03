---
name: spec-wave-info
description: "Use quando o usuário perguntar se o repositório atual já está configurado com spec-wave, qual GitHub Project está vinculado, qual versão da CLI foi usada no init, ou se a skill instalada está atualizada. Gatilhos: 'o spec-wave está configurado aqui?', 'qual o board deste repo?', 'status do spec-wave'. Para um diagnóstico completo de auth e workflows use a skill doctor."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave info — status de configuração

Mostra se o repositório atual foi configurado e valida a skill instalada.

| Flag | Descrição |
|------|-----------|
| `--json` | Saída JSON (`{"initialized":bool, ..., "skill":{...}}`) para parsing programático. |

## Passos

1. Execute:
   ```bash
   npx @spec-wave/cli@latest info
   ```

2. **Se inicializado**, apresente ao usuário os dados do `.spec-wave.json`: `owner/repo`, `project.title` + `project.url`, `version` da CLI e `initializedAt`.

3. **Se NÃO inicializado**, pergunte: "Este repositório ainda não foi configurado com o spec-wave. Quer rodar o `init` agora?"
   - Sim → use a skill **setup**.
   - Não → encerre sem alterar nada.

4. **Se a saída indicar skill pendente** (aviso "Skill pendente de instalação/atualização" ou, no `--json`, `skill.installNeeded: true`), ofereça resolver:
   - skill `ausente` → `npx @spec-wave/cli@latest install-skill`
   - skill `desatualizada` → `npx @spec-wave/cli@latest update` (skill **update**)

   Lembre de recarregar o agente depois.

5. Se a `version` do arquivo divergir de `npx @spec-wave/cli@latest --version`, sugira `npx @spec-wave/cli@latest refresh --config` (reescreve o `.spec-wave.json` com os dados atuais do Project) ou a skill **update**.

## O que o comando valida além do arquivo

Para cada agente de código detectado no diretório, compara a cópia instalada da skill com a versão empacotada na CLI — uma cópia **global** atualizada também conta. No `--json`, o campo `skill` traz `{agentsDetected, installNeeded, pending:[{agent, reason, path}]}`.
