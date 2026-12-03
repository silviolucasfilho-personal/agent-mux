# Tech Context (`.github/config/tech_context.yml`)

Fonte de verdade **estática** da stack do sistema (RFC-002 §4). O `generate-plan` lê este arquivo para embasar o plano técnico e usar **APENAS** as tecnologias e serviços nele declarados — sem ele, o plano fica genérico e pode inventar APIs inexistentes.

O `npx @spec-wave/cli@latest init` gera um **scaffold de exemplo** que **deve ser adaptado** à stack real. Use este fluxo quando o arquivo estiver ausente ou desatualizado.

## Como ajudar a criar

1. **Confirme a ausência:** tente `Read .github/config/tech_context.yml`. Se já existir, confirme com o usuário se reflete a stack atual e pule para o fim.

2. **Detecte a stack lendo os arquivos do repositório** (use Read — **não invente**):

   | Arquivo | O que extrair |
   |---------|---------------|
   | `package.json` | backend/frontend e libs (`@nestjs/core`, `next`, `react`, `@prisma/client`, `express`) |
   | `pom.xml` / `build.gradle` | stack Java |
   | `requirements.txt` / `pyproject.toml` | stack Python |
   | `go.mod` | stack Go |
   | `prisma/schema.prisma` ou `migrations/` | tabelas e colunas para `database_schemas` |
   | `Dockerfile` / `docker-compose.yml` / charts Helm | `infra` |
   | enums de RBAC no código | `security.rbac_roles` |

3. **Rascunhe** o YAML seguindo EXATAMENTE este schema. Preencha só o que conseguir confirmar; deixe `# TODO` no que faltar:

   ```yaml
   system_info:
     name: "<nome do sistema>"
     stack:
       backend: "<ex.: Node.js (NestJS v11)>"
       frontend: "<ex.: Next.js 16 (React 19)>"
       database: "<ex.: PostgreSQL (Prisma 5)>"
       infra: "<ex.: Docker / Kubernetes>"
     architecture: "<ex.: Monorepo Nx / Microservices>"
   security:
     auth_protocol: "<ex.: JWT>"
     rbac_roles: ["ADMIN", "..."]
   database_schemas:
     - table: "<tabela>"
       columns: "<col1, col2, ...>"
   existing_services:
     - name: "<serviço>"
       endpoint: "<caminho>"
       auth: "<ex.: JWT, mTLS>"
   internal_libraries:
     - "<lib interna>"
   decisoes_de_modelagem:        # opcional — recursos COMPARTILHADOS entre features
     - recurso: "<nome>"
       decisao: "<a modelagem decidida>"
       criada_por: "<FT-xx.y | #N | SEM DONO>"
   ```

   Em `decisoes_de_modelagem`, o campo `criada_por:` é **obrigatório por entrada**: é ele que transforma "não existe feature que crie isso" de nota perdida em pendência — `SEM DONO` aparece no `spec-wave audit` como item de checklist antes de planejar a milestone.

4. **Mostre o rascunho ao usuário e peça confirmação/ajustes** antes de gravar — ele conhece serviços internos e roles que o código pode não revelar.

5. **Grave** com Write em `.github/config/tech_context.yml`.

6. **Oriente a commitar e pushar antes de seguir** — o Action lê do repositório, não do disco local. Sugira ao usuário rodar, via prefixo `!`:

   ```
   !git add .github/config/tech_context.yml && git commit -m "chore: tech_context.yml [spec-wave]" && git push
   ```
