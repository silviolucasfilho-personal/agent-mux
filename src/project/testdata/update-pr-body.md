Atualização gerada por `spec-wave update` (CLI v1.7.6).

Base: `main` · Branch: `spec-wave/update-v1.7.6`

## Arquivos do repositório

- `.github/workflows/qa.yml` — desatualizado
- `.spec-wave.json` — versionado na base e divergente do local

## .spec-wave.json

Incluído neste PR — versionado na base e divergente do local.

## Labels — JÁ aplicadas em `main`, fora deste PR

Label é metadado do repositório e não pode ser versionada: estas mudanças já valem, com ou sem o merge deste PR.

- criadas: `a`
- removidas (descontinuadas): `b`, `c`

## Skill dos agentes

Incluída neste PR, nos arquivos listados acima: `Claude Code`. Esta cópia da skill é conteúdo do repositório — o merge em `main` é o que a entrega a quem clonar.

Atualizada só na máquina local: `Cursor`. Esta cópia não é versionada no repositório e não faz parte deste PR.

---
Depois do merge, `npx @spec-wave/cli@1.7.6 update --dry-run` deve reportar tudo em dia.
