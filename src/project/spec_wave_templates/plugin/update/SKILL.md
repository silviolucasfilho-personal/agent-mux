---
name: spec-wave-update
description: "Use depois de atualizar a CLI @spec-wave/cli, ou quando a skill instalada, o .spec-wave.json e os workflows/labels do repositório ficaram para trás da versão atual. Detecta e atualiza SÓ o que divergiu. Gatilhos: 'atualizar spec-wave', 'a skill está desatualizada', 'os workflows estão velhos', 'update do spec-wave'. Para configurar do zero use a skill setup; para remover, uninstall."
allowed-tools:
  - Bash(npx @spec-wave/cli@latest *)
  - Read
---

# spec-wave update — traz tudo para a versão atual

Atualiza **somente o que divergiu** da versão da CLI: a **skill** instalada (por agente), o **`.spec-wave.json`** local e os **workflows/labels** do repositório.

| Flag | Descrição |
|------|-----------|
| `--global` | Verifica a skill no escopo do usuário (padrão: projeto). |
| `--skip-skill` | Não verifica/atualiza a skill instalada. |
| `--skip-config` | Não verifica/atualiza o `.spec-wave.json`. |
| `--skip-repo` | Não verifica/atualiza workflows e labels do repo. |
| `--branch [nome]` | Envia os arquivos do repo como **Pull Request** numa branch, em um único commit (sem valor: `spec-wave/update-v<versão>`). |
| `--config-in-pr` / `--no-config-in-pr` | Força incluir/excluir o `.spec-wave.json` do PR. |
| `--skill-in-pr` / `--no-skill-in-pr` | Força incluir/excluir a skill dos agentes do PR. |
| `--dry-run` | Mostra o que seria atualizado sem alterar nada. |
| `--yes` | Aplica sem pedir confirmação. |

## Passos

1. **Sempre comece com `--dry-run`:**
   ```bash
   npx @spec-wave/cli@latest update --dry-run
   ```

2. Mostre ao usuário o resumo por categoria (skill / config / arquivos do repo / labels). Se **nada** divergiu, informe que já está tudo na versão atual e encerre.

3. Com a aprovação, aplique — e **prefira o Pull Request**:
   ```bash
   npx @spec-wave/cli@latest update --yes --branch   # 1 commit atômico + PR (recomendado)
   npx @spec-wave/cli@latest update --yes            # commits diretos na branch default
   ```
   Limite o escopo com `--skip-skill`, `--skip-config` ou `--skip-repo` se o usuário só quiser parte.

4. **Onde cada coisa aterrissa:**
   - **workflows e templates de issue** → no PR (com `--branch`) ou commitados direto na branch default
   - **labels** → sempre direto na base: são metadado do repositório, não há como versioná-las
   - **`.spec-wave.json` e a skill** → o comando **consulta a base** e vai pelo mesmo caminho do arquivo: se o repositório já versiona aquele caminho, a atualização entra no PR; se não versiona, fica só local e o usuário precisa commitá-la. Force com `--config-in-pr` / `--skill-in-pr` se o projeto quiser passar a versionar.
   - a skill é gravada em disco nos dois casos — é a cópia que o agente carrega

5. Se a skill foi atualizada, oriente a **recarregar/reiniciar o agente** para pegar a nova versão.

## Por que isso é necessário

A skill instalada é uma **cópia estática** — ela não acompanha o `npx @spec-wave/cli@latest` sozinha. Se o banner de versão no topo do arquivo instalado for menor que `npx @spec-wave/cli@latest --version` (ou estiver ausente), está desatualizada.

Para atualizar **só a skill**, sem tocar em config e repo:

```bash
npx @spec-wave/cli@latest install-skill --force
```
