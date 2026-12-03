# Fase 3 — revisão de conteúdo

O gerador escreve cada spec isoladamente, a partir do corpo de uma issue. Ele é bom nisso:
as seções vêm completas, os requisitos rastreados, os fluxos coerentes **dentro** do
documento. O que ele estruturalmente não consegue ver é a relação entre os documentos —
porque, quando escreveu o primeiro, os outros não existiam.

É exatamente aí que moram os problemas que custam caro depois. Por isso a regra desta fase:
**leia as specs como conjunto, não uma a uma.**

## Como ler

Leia todas na íntegra antes de julgar qualquer uma. Ao ler a quinta, você reconhece na
primeira uma contradição que era invisível quando ela era o único documento.

Vale montar, enquanto lê, um mapa mental de três coisas:

- **regras compartilhadas** — um teto, uma ordem de prioridade, uma janela de tempo que
  aparece em mais de uma feature;
- **quem depende de quem** — e em que direção cada spec declara a dependência;
- **afirmações sobre o mundo** — "tal feature ainda não existe", "isso é feito por X".

As três classes de problema abaixo saem desse mapa.

## Classe 1 — contradição entre specs

Duas features descrevem a mesma regra de formas que não fecham: contagens diferentes,
prioridades diferentes, a mesma janela de tempo medida a partir de marcos diferentes.

Isso é grave porque cada spec, sozinha, parece certa. O erro só existe no par — e vira dois
comportamentos incompatíveis em produção, descobertos na integração.

Ao encontrar, verifique qual das duas está alinhada com a fonte normativa (o corpo da issue,
o documento de requisitos) antes de propor a correção. Frequentemente uma está certa e a
outra derivou.

## Classe 2 — dependência que não fecha

Três formatos, todos vistos de verdade:

**Aponta para algo que não existe.** A feature A declara que seu componente vive na feature
B, e a spec de B não menciona esse componente em lugar nenhum. Alguém vai descobrir isso na
implementação, quando já for caro.

**Direção invertida ou circular.** A declara depender de B enquanto B declara depender de A.
Uma spec bem gerada às vezes corrige isso sozinha e **documenta a correção** — quando vir
uma nota dessas, confira se a outra ponta concorda.

**Inversão de sequenciamento entre milestones.** A dependência bloqueante está numa
milestone que vence *depois* da que depende dela. Não é erro de spec — é erro de
planejamento que só aparece quando se olha as datas junto com as dependências. Levante
sempre, porque ninguém mais vai olhar para os dois ao mesmo tempo.

**Como verificar de forma barata:** `spec-wave audit --milestone <nome>` cruza as
seções de Dependências de todas as specs e acusa ciclo, inversão de milestone,
referência sem alvo e sobreposição com código (Fase 3.5 da skill). O que sobra
para o olho é a parte semântica: a outra ponta concorda com a direção e o
escopo do que foi declarado?

## Classe 3 — afirmação que a própria rodada tornou falsa

Esta é sutil e específica de gerar várias specs de uma vez: a spec gerada às 10h afirma
"tal feature ainda não possui spec" e às 10h20 essa spec passa a existir — gerada pela
mesma rodada.

**Cuidado ao corrigir:** a mesma frase costuma aparecer várias vezes no documento, sobre
alvos diferentes, e só algumas ficaram obsoletas. Verifique alvo por alvo antes de editar.
Corrigir por padrão de texto transforma afirmação verdadeira em falsa.

E note *como* corrigir: quando a afirmação obsoleta era a **justificativa** de um TODO, a
pergunta não desaparece — ela muda de razão. Reescreva a justificativa apontando onde a
questão vive agora, em vez de apagar a frase e deixar o TODO sem explicação.

## Também procure

- **Sobreposição com feature já entregue.** Se uma spec descreve algo que uma feature
  fechada já faz, há risco de duplicar comportamento em produção. Confira o estado da issue
  antiga — "fechada" muda a conversa de "coordenar" para "não quebrar o que existe".
- **Regra que contradiz outra regra da mesma spec.** Raro, mas acontece quando uma regra é
  categórica ("nunca expor dado individual") e outra define um recorte fino o bastante para
  violá-la na prática. Vale destacar: costuma ser o achado de maior severidade.
- **Parâmetro declarado como "definido previamente" que ninguém definiu.** Limiares, prazos,
  número de tentativas. Individualmente parecem detalhe; juntos costumam ser uma decisão só,
  sem dono.

## Como classificar o que encontrou

**Achado material** — muda o desenho de uma feature, ou tem risco em produção. Vai como
comentário na issue correspondente, contendo: a regra que o originou (citada), por que não
se resolve no `plan`, e a decisão necessária. Se o achado tem dois lados (duas features
discordando), comente **nos dois**, apontando um para o outro — quem abrir só uma issue
precisa enxergar o quadro inteiro.

**Lacuna paramétrica** — falta um número. Não bloqueia o `plan`. Agrupe por tema no
relatório final: doze lacunas espalhadas costumam ser seis decisões, e uma lista de doze
itens soltos não é acionável.

O teste para separar as duas: *se ninguém decidir isso, o que acontece?* Se a resposta é
"implementam errado" ou "duas partes se comportam de formas incompatíveis", é material. Se
é "implementam com um valor provisório e ajustam depois", é paramétrico.

## O que não fazer

Não reescreva a spec para consertar o que encontrou. A spec é registro do que foi gerado a
partir da fonte normativa; a correção de regra é decisão do PO, e o lugar dela é a issue.
Editar o documento direto faz a decisão parecer tomada — e ninguém consegue rastrear quem
a tomou.

A exceção é o erro factual puro (Classe 3), que não é decisão de ninguém — e, mesmo aí,
só com pedido explícito do usuário.
