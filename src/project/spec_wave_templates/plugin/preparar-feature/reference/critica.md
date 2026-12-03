# A crítica adversarial na prática

O que este arquivo acrescenta ao fluxo: a crítica **não é um veredito**, é uma amostra. Tratá-la
como veredito produz os dois erros caros — aceitar um documento defeituoso porque a passada veio
limpa, e reescrever lógica correta porque um finding disse para reescrever.

## A crítica é não-determinística

Passadas sucessivas sobre o **mesmo arquivo** dão vereditos diferentes. Três passadas medidas sobre
o mesmo `plan.md`, sem editar nada entre a primeira e a segunda além da correção que a primeira
pediu:

| Passada | Achados |
|---|---|
| 1 | 1 menor — um refetch disparado por posição quando o item já vinha no payload |
| 2 | 2 menores — a correção da passada 1 tinha ficado **pela metade** (uma seção corrigida, outra não, o plano contradizendo a si mesmo) + uma regra descrita de duas formas |
| 3 | 2 menores, ambos novos — do tipo "o plano não explica X", não mais contradição |

Em outra Feature, duas passadas sobre o mesmo arquivo e o mesmo modelo deram
`✅ Nenhuma contradição encontrada` e depois `1 GRAVE` — e o defeito já estava lá na primeira.

**Leia "nenhuma contradição encontrada" como *um revisor não achou nada nesta passada*.**

### Três consequências práticas

1. **Reaplique a crítica depois de editar**, mesmo com veredito `limpa`. Foi a segunda passada que
   pegou a correção incompleta, e custa um minuto.
2. **Findings "menores" podem ser substantivos.** O primeiro do exemplo era um round-trip
   desperdiçado no caso mais comum — não bloqueava o `ready`, mas era defeito real.
3. **Saiba parar.** Quando os achados viram "o plano não explica X" em vez de "o plano se
   contradiz", o retorno virou marginal. Corrija o que você mesmo introduziu e siga.

## Antes de corrigir, confira o finding contra o arquivo

A crítica produz os dois tipos de erro, e eles pedem respostas opostas.

**Falso positivo.** O padrão já observado: o texto do finding termina em "não é contradição real" e
a severidade sai `grave` mesmo assim. Aí o ajuste é tornar o documento **mais explícito no ponto
citado**, não reescrever a lógica. Reescrever a lógica de um plano correto por causa de um finding
mal calibrado é o pior desfecho disponível: custa a revisão e introduz o defeito que não existia.

**Defeito real.** Também já observado: o plano dizia duas vezes "esta feature não cria tabela nem
coluna (RN15)" e trazia um `CREATE TABLE` com uma coluna de texto livre, violando de quebra uma
decisão registrada no `tech_context`. Nenhuma leitura superficial pegaria — as duas afirmações
estavam a páginas de distância.

**Cite o trecho do arquivo que confirma ou refuta o finding.** É o que distingue "corrigi o que a
IA mandou" de "verifiquei e o problema existe", e é o que o usuário precisa para julgar a sua
correção sem reler o documento inteiro.

## Qual superfície corrigir

O achado cita âncoras, e a âncora diz onde corrigir:

| O achado cita | Corrija |
|---|---|
| seções do plano técnico | `plan.md` |
| `Story N` / `Task N.M` | `decomposition.md` — são títulos daquele arquivo |

Confundir as duas trava o ciclo: você corrige o documento errado, recritica, e o mesmo achado volta.

**Mas verifique se o defeito nasce acima.** Um achado que aponta uma `Task` pode ter a causa no
`plan.md`. Corrigir só o rascunho deixa os dois divergentes, e a próxima geração traz o defeito de
volta. A regra: se o achado descreve uma **decisão técnica**, corrija nos dois; se descreve um
**recorte de escopo**, o rascunho basta.

## Recriticar sem regerar

```bash
npx @spec-wave/cli@latest run <n> --yes --step critique
```

**Nunca `--step plan` para isso.** Ele regera o documento do zero e descarta a correção — é o erro
que faz o ciclo não convergir, porque cada rodada recomeça do mesmo lugar.

Existe também `critique --file <caminho>`, que é **consulta**: não comenta na issue, não aplica
label e não consome tentativa. Útil para conferir uma correção antes de gastar o portão.

## Quando a crítica esgota

Depois de N reprovas seguidas (3, por padrão) o fluxo aplica `spec-wave:needs-human` e para.

Isso não é um erro a contornar — é o fluxo dizendo que a correção automática não está convergindo.
Pare e envolva o usuário. A label sai à mão, e sair dela sem resolver a causa só adia o mesmo
impasse para a próxima passada.

O mesmo vale para `spec-wave:critique-failed`: o caminho de retomada é **corrigir o documento e
recriticar**, nunca regerar.
