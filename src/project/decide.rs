//! `agent-mux project decide <n>` and `V` on the Project screens: a
//! person's decisions on the findings of a critique (spec §42.6).
//!
//! The rules and the comment are spec-wave's (`critique.mjs`, written by
//! its UI's Technical review): a finding is corrected in the document
//! (the default, which leaves no record), said to be wrong because the
//! document is right (`plano-correto`), or accepted as a known risk
//! (`ignorar`). The decisions are one comment on the issue; the latest
//! of a kind is the one in force, so a new one carries the earlier
//! decisions it did not change. Nothing else is written here: the next
//! critique reads the comment, lets a decided finding through its gate,
//! and adds `spec-wave:risk-accepted` when a risk was accepted.
//!
//! [`Ops::decide_plan`] only reads; [`Ops::decide_write`] writes the one
//! comment.

use super::critique::{
    self, DISPOSITION_ACCEPT, DISPOSITION_CORRECT, Decision, Decisions, Kind, Listed,
};
use super::github;
use super::ops::{Ops, Report};

/// What the operator asked for. Fingerprints may be shortened to a
/// prefix of four or more characters that names one finding.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ask {
    /// The critique the findings are of; the last one on the issue when
    /// not given.
    pub kind: Option<Kind>,
    /// Findings accepted as a known risk.
    pub accept: Vec<String>,
    /// Findings the document is right about.
    pub correct: Vec<String>,
    /// Findings whose decision is taken back.
    pub clear: Vec<String>,
    /// Why, for the decisions of this call.
    pub note: Option<String>,
    /// An instruction for the next critique; `Some(None)` removes it.
    pub guidance: Option<Option<String>>,
}

impl Ask {
    /// Nothing is decided: the plan only lists.
    pub fn is_empty(&self) -> bool {
        self.accept.is_empty()
            && self.correct.is_empty()
            && self.clear.is_empty()
            && self.guidance.is_none()
    }
}

/// The findings of the last critique, and the decisions that would be in
/// force after the ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecidePlan {
    pub number: u64,
    pub kind: Kind,
    pub findings: Vec<Listed>,
    /// In force now.
    pub standing: Decisions,
    /// In force after the write.
    pub decisions: Decisions,
    pub lines: Vec<String>,
}

impl DecidePlan {
    pub fn changed(&self) -> bool {
        self.standing != self.decisions
    }
}

/// The word for a disposition, for a reader.
pub fn disposition_word(d: Option<&str>) -> &'static str {
    match d {
        Some(DISPOSITION_ACCEPT) => "accepted as a risk",
        Some(DISPOSITION_CORRECT) => "the document is right",
        _ => "no decision: it blocks while grave",
    }
}

/// The kind of the last critique that left a comment.
fn last_kind(comments: &[String]) -> Option<Kind> {
    comments.iter().rev().find_map(|body| {
        [Kind::Spec, Kind::Plan, Kind::Stories, Kind::Bug, Kind::Qa]
            .into_iter()
            .find(|k| critique::last_findings(std::slice::from_ref(body), *k).is_some())
    })
}

/// The finding a reference names: its fingerprint, or a prefix of it.
fn resolve<'a>(findings: &'a [Listed], reference: &str) -> Result<&'a Listed, String> {
    let r = reference.trim().to_lowercase();
    let hits: Vec<&Listed> = findings
        .iter()
        .filter(|f| f.fingerprint == r || (r.len() >= 4 && f.fingerprint.starts_with(&r)))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!(
            "\"{reference}\" is no finding of the last critique: {}",
            if findings.is_empty() {
                "it found none".to_string()
            } else {
                findings
                    .iter()
                    .map(|f| f.fingerprint.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        )),
        _ => Err(format!(
            "\"{reference}\" names {} findings: give more of it",
            hits.len()
        )),
    }
}

/// Pure: the plan of an ask over an issue's comments, oldest first.
pub fn plan(number: u64, comments: &[String], ask: &Ask) -> Result<DecidePlan, String> {
    let kind = match ask.kind.or_else(|| last_kind(comments)) {
        Some(k) => k,
        None => {
            return Err(format!(
                "no critique left its findings on #{number}: there is nothing to decide"
            ));
        }
    };
    let findings = critique::last_findings(comments, kind).ok_or_else(|| {
        format!(
            "no critique of {} left its findings on #{number}",
            kind.document()
        )
    })?;
    let standing = critique::parse_decisions(comments, kind);
    let mut decisions = standing.clone();
    let mut seen: Vec<&str> = Vec::new();
    let note = ask.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
    for (list, disposition) in [
        (&ask.accept, Some(DISPOSITION_ACCEPT)),
        (&ask.correct, Some(DISPOSITION_CORRECT)),
        (&ask.clear, None),
    ] {
        for reference in list {
            let f = resolve(&findings, reference)?;
            if seen.contains(&f.fingerprint.as_str()) {
                return Err(format!(
                    "the finding {} is decided twice in one call",
                    f.fingerprint
                ));
            }
            seen.push(&f.fingerprint);
            decisions.list.retain(|d| d.fingerprint != f.fingerprint);
            if let Some(disposition) = disposition {
                decisions.list.push(Decision {
                    fingerprint: f.fingerprint.clone(),
                    disposition: disposition.to_string(),
                    anchor: f.anchor.clone().filter(|a| !a.trim().is_empty()),
                    summary: Some(f.text.clone()),
                    note: note.map(str::to_string),
                });
            }
        }
    }
    if let Some(g) = &ask.guidance {
        decisions.guidance = g
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(str::to_string);
    }

    let mut lines = vec![format!(
        "#{number}: the last critique of {} left {} finding(s)",
        kind.document(),
        findings.len()
    )];
    for f in &findings {
        let (was, now) = (
            standing.get(&f.fingerprint).map(|d| d.disposition.as_str()),
            decisions
                .get(&f.fingerprint)
                .map(|d| d.disposition.as_str()),
        );
        lines.push(format!(
            "  {} {:<5} {}{}",
            f.fingerprint,
            f.severity,
            f.anchor
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .map(|a| format!("{a}: "))
                .unwrap_or_default(),
            f.text
        ));
        lines.push(if was == now {
            format!("           {}", disposition_word(now))
        } else {
            format!(
                "           {} → {}",
                disposition_word(was),
                disposition_word(now)
            )
        });
    }
    // a decision on a finding the last critique did not raise stays in force
    let kept = decisions
        .list
        .iter()
        .filter(|d| !findings.iter().any(|f| f.fingerprint == d.fingerprint))
        .count();
    if kept > 0 {
        lines.push(format!(
            "  {kept} earlier decision(s) on findings the last critique did not raise stay in force"
        ));
    }
    if standing.guidance != decisions.guidance {
        lines.push(format!(
            "  instruction for the next critique: {}",
            decisions.guidance.as_deref().unwrap_or("none")
        ));
    } else if let Some(g) = &decisions.guidance {
        lines.push(format!("  instruction for the next critique (kept): {g}"));
    }
    Ok(DecidePlan {
        number,
        kind,
        findings,
        standing,
        decisions,
        lines,
    })
}

impl<'a> Ops<'a> {
    /// Reads the issue's comments and says what the decisions would be.
    /// Nothing is written.
    pub fn decide_plan(&self, number: u64, ask: &Ask) -> Result<DecidePlan, String> {
        let detail = github::issue_detail(self.tools, self.cfg, number)?;
        let bodies: Vec<String> = detail.comments.iter().map(|c| c.body.clone()).collect();
        plan(number, &bodies, ask)
    }

    /// Writes the decisions as one comment, the one the next critique
    /// reads. No label changes here.
    pub fn decide_write(&self, plan: &DecidePlan) -> Result<Report, String> {
        let mut r = Report::default();
        let n = plan.number;
        if !plan.changed() {
            r.say(format!(
                "#{n}: the decisions are already so: nothing was written"
            ));
            return Ok(r);
        }
        // who decided, when gh can say: best effort, as spec-wave's UI does
        let author = github::login(self.tools, self.cfg.root()).ok();
        let comment = critique::render_decisions_comment(
            plan.kind,
            &plan.decisions.list,
            plan.decisions.guidance.as_deref(),
            author.as_deref().map(str::trim).filter(|a| !a.is_empty()),
        );
        super::write::comment(self.tools, self.cfg, n, &comment)?;
        r.touch(n);
        let count = |which: &str| {
            plan.decisions
                .list
                .iter()
                .filter(|d| d.disposition == which)
                .count()
        };
        r.say(format!(
            "#{n}: the decisions on the critique of {} are on the issue ({} accepted as a risk, {} where the document is right{})",
            plan.kind.document(),
            count(DISPOSITION_ACCEPT),
            count(DISPOSITION_CORRECT),
            if plan.decisions.guidance.is_some() {
                ", with an instruction"
            } else {
                ""
            }
        ));
        r.say(
            "They take effect in the next critique, which you start: the labels on the issue are as they were",
        );
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::critique::Finding;

    fn finding(severity: &str, anchor: &str, text: &str) -> Finding {
        Finding {
            severity: severity.into(),
            anchor: Some(anchor.into()),
            text: text.into(),
        }
    }

    fn comments() -> (Vec<String>, Vec<String>) {
        let findings = vec![
            finding("grave", "Backend", "A regra é invertida."),
            finding("grave", "Dados", "Falta a migração."),
            finding("menor", "", "Um nome difere."),
        ];
        let fps = findings
            .iter()
            .map(|f| {
                critique::fingerprint(
                    Kind::Plan,
                    f.anchor.as_deref().filter(|a| !a.is_empty()),
                    &f.text,
                )
            })
            .collect();
        (
            vec![
                "a person's comment".to_string(),
                critique::render_comment(Kind::Plan, &findings, 1, 3, "m"),
            ],
            fps,
        )
    }

    #[test]
    fn with_nothing_asked_the_plan_lists_the_last_critiques_findings() {
        let (c, fps) = comments();
        let p = plan(7, &c, &Ask::default()).unwrap();
        assert_eq!(p.kind, Kind::Plan);
        assert_eq!(p.findings.len(), 3);
        assert!(!p.changed());
        let text = p.lines.join("\n");
        assert!(text.contains("the last critique of plan.md left 3 finding(s)"));
        assert!(
            text.contains(&format!("{} grave Backend: A regra é invertida.", fps[0])),
            "{text}"
        );
        assert!(text.contains("no decision: it blocks while grave"));
        // an issue no critique wrote on has nothing to decide
        assert!(
            plan(7, &["oi".to_string()], &Ask::default())
                .unwrap_err()
                .contains("nothing to decide")
        );
        assert!(
            plan(
                7,
                &c,
                &Ask {
                    kind: Some(Kind::Qa),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .contains("no critique of qa-plan.md")
        );
    }

    #[test]
    fn a_decision_is_kept_by_the_next_call_and_read_by_the_next_critique() {
        let (mut c, fps) = comments();
        let first = plan(
            7,
            &c,
            &Ask {
                accept: vec![fps[0][..5].to_string()],
                note: Some("  conhecido, sai na v2 ".into()),
                guidance: Some(Some("olhe a seção de dados".into())),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(first.changed());
        assert!(
            first
                .lines
                .join("\n")
                .contains("no decision: it blocks while grave → accepted as a risk")
        );
        let body = critique::render_decisions_comment(
            first.kind,
            &first.decisions.list,
            first.decisions.guidance.as_deref(),
            Some("ana"),
        );
        // spec-wave's comment, which its CLI reads back
        assert!(body.starts_with(
            "<!-- spec-wave:critique-decisions kind=plan -->\n\n🧭 **Decisões do Tech Leader sobre a crítica** — por @ana\n\n### ⚠️ Aceitos como risco\n\n- **Backend** — A regra é invertida.\n  - Justificativa: conhecido, sai na v2\n\n### 🧭 Instrução para a próxima crítica\n\nolhe a seção de dados\n\n```json spec-wave:decisions\n{\n  \"kind\": \"plan\",\n  \"guidance\": \"olhe a seção de dados\",\n  \"decisions\": [\n    {\n      \"fingerprint\": \""
        ), "{body}");
        assert!(
            body.ends_with("\"note\": \"conhecido, sai na v2\"\n    }\n  ]\n}\n```"),
            "{body}"
        );
        c.push(body);

        // a second call changes another finding: the first decision stays
        let second = plan(
            7,
            &c,
            &Ask {
                correct: vec![fps[1].clone()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(second.decisions.list.len(), 2);
        assert_eq!(
            second.decisions.guidance.as_deref(),
            Some("olhe a seção de dados")
        );
        c.push(critique::render_decisions_comment(
            second.kind,
            &second.decisions.list,
            second.decisions.guidance.as_deref(),
            None,
        ));

        // the gate: neither grave finding blocks, and the risk is named
        let in_force = critique::parse_decisions(&c, Kind::Plan);
        let raised = vec![
            finding("grave", "backend", "a regra e invertida"),
            finding("grave", "Dados", "Falta a migração."),
            finding("grave", "Novo", "Outro problema."),
        ];
        let applied = critique::apply_decisions(&raised, &in_force, Kind::Plan);
        assert_eq!(applied.accepted.len(), 1);
        assert_eq!(
            applied.accepted[0].1.as_deref(),
            Some("conhecido, sai na v2")
        );
        assert_eq!(applied.asserted.len(), 1);
        assert_eq!(applied.blocking.len(), 1);
        assert_eq!(applied.blocking[0].text, "Outro problema.");
        let risk = critique::render_risk_accepted(Kind::Plan, &applied.accepted);
        assert!(risk.starts_with("<!-- spec-wave:risk-accepted kind=plan -->\n\n⚠️ **Findings graves aceitos como risco pelo Tech Leader**"), "{risk}");
        assert!(risk.ends_with(
            "A label `spec-wave:risk-accepted` fica na issue como marca dessa decisão."
        ));
        let prompt = critique::decisions_for_prompt(&in_force);
        assert!(
            prompt.starts_with(
                "## Decisões do Tech Leader sobre a crítica anterior\n\nO Tech Leader AFIRMA"
            ),
            "{prompt}"
        );
        assert!(prompt.contains("ACEITOS COMO RISCO conhecido"));
        assert!(
            prompt
                .contains("### Instrução do Tech Leader para esta rodada\n\nolhe a seção de dados")
        );
        // the decisions of another kind are not these
        assert!(critique::parse_decisions(&c, Kind::Stories).is_empty());
        assert_eq!(critique::decisions_for_prompt(&Decisions::default()), "");

        // taking one back, and removing the instruction
        let third = plan(
            7,
            &c,
            &Ask {
                clear: vec![fps[0].clone()],
                guidance: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(third.decisions.list.len(), 1);
        assert!(third.decisions.guidance.is_none());
    }

    #[test]
    fn what_names_no_finding_or_two_is_refused() {
        let (c, fps) = comments();
        let ask = |accept: &str| Ask {
            accept: vec![accept.to_string()],
            ..Default::default()
        };
        assert!(
            plan(7, &c, &ask("zzzzzzzz"))
                .unwrap_err()
                .contains("is no finding")
        );
        // a prefix under four characters names nothing
        assert!(
            plan(7, &c, &ask(&fps[0][..3]))
                .unwrap_err()
                .contains("is no finding")
        );
        let twice = Ask {
            accept: vec![fps[0].clone()],
            correct: vec![fps[0].clone()],
            ..Default::default()
        };
        assert!(plan(7, &c, &twice).unwrap_err().contains("decided twice"));
        // a block nobody can read is no decision
        let mut broken = c.clone();
        broken.push(
            "<!-- spec-wave:critique-decisions kind=plan -->\n```json spec-wave:decisions\n{oops\n```"
                .into(),
        );
        assert!(critique::parse_decisions(&broken, Kind::Plan).is_empty());
    }

    /// The three texts as spec-wave's own `critique.mjs` renders them
    /// for the same input (run with node on 2026-11-28).
    #[test]
    fn the_comments_are_spec_waves_byte_for_byte() {
        let fp = critique::fingerprint(Kind::Plan, Some("Backend"), "A regra é invertida.");
        assert_eq!(fp, "b63a4189");
        let list = vec![
            Decision {
                fingerprint: fp,
                disposition: DISPOSITION_ACCEPT.into(),
                anchor: Some("Backend".into()),
                summary: Some("A regra é invertida.".into()),
                note: Some("conhecido, sai na v2".into()),
            },
            Decision {
                fingerprint: "x".into(),
                disposition: DISPOSITION_CORRECT.into(),
                anchor: None,
                summary: Some("Falta a migração.".into()),
                note: None,
            },
        ];
        assert_eq!(
            critique::render_decisions_comment(Kind::Plan, &list, Some("olhe"), Some("ana")),
            "<!-- spec-wave:critique-decisions kind=plan -->\n\n🧭 **Decisões do Tech Leader sobre a crítica** — por @ana\n\n### ✅ Documento está correto\n\n> A próxima crítica recebe estas afirmações como contexto.\n\n- Falta a migração.\n\n### ⚠️ Aceitos como risco\n\n- **Backend** — A regra é invertida.\n  - Justificativa: conhecido, sai na v2\n\n### 🧭 Instrução para a próxima crítica\n\nolhe\n\n```json spec-wave:decisions\n{\n  \"kind\": \"plan\",\n  \"guidance\": \"olhe\",\n  \"decisions\": [\n    {\n      \"fingerprint\": \"b63a4189\",\n      \"disposition\": \"ignorar\",\n      \"anchor\": \"Backend\",\n      \"summary\": \"A regra é invertida.\",\n      \"note\": \"conhecido, sai na v2\"\n    },\n    {\n      \"fingerprint\": \"x\",\n      \"disposition\": \"plano-correto\",\n      \"anchor\": null,\n      \"summary\": \"Falta a migração.\",\n      \"note\": null\n    }\n  ]\n}\n```"
        );
        assert_eq!(
            critique::render_risk_accepted(
                Kind::Plan,
                &[(
                    finding("grave", "Backend", "A regra é invertida."),
                    Some("n".into())
                )]
            ),
            "<!-- spec-wave:risk-accepted kind=plan -->\n\n⚠️ **Findings graves aceitos como risco pelo Tech Leader**\n\nEstes achados **não** bloquearam o avanço — a decisão foi humana e explícita:\n\n- **Backend** — A regra é invertida.\n  - Justificativa: n\n\nA label `spec-wave:risk-accepted` fica na issue como marca dessa decisão."
        );
        assert_eq!(
            critique::decisions_for_prompt(&Decisions {
                list,
                guidance: Some("olhe".into()),
            }),
            "## Decisões do Tech Leader sobre a crítica anterior\n\nO Tech Leader AFIRMA que os pontos abaixo estão corretos no documento. Leve a afirmação em conta: se ela resolve o problema, NÃO repita o finding. Se você ainda discorda, pode levantá-lo de novo — mas explique por que a afirmação do Tech Leader não procede.\n\n- Falta a migração.\n\nOs pontos abaixo foram ACEITOS COMO RISCO conhecido. Não os levante de novo.\n\n- **Backend** — A regra é invertida.\n\n### Instrução do Tech Leader para esta rodada\n\nolhe\n"
        );
    }
}
