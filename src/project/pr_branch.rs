//! The pure rules of an update by pull request (spec §44.1): the port of
//! spec-wave's `lib/pr-branch.mjs` (1.7.6, read on 2026-12-03).
//!
//! What goes to GitHub (the commit's message, the pull request's title
//! and body) is spec-wave's text, so a repository updated by either tool
//! reads the same. What agent-mux prints is its own.

use super::config::CONFIG_FILE;

/// The branch when none is named. No timestamp on purpose: a second run
/// for the same version reuses the same pull request.
pub fn auto_branch_name(version: &str) -> String {
    format!("spec-wave/update-v{version}")
}

/// The branch `uninstall --pr` opens its pull request from.
pub const UNINSTALL_BRANCH: &str = "spec-wave/uninstall";

const MAX_BRANCH_LENGTH: usize = 200;

/// The name of the branch, checked before any network call: git's
/// `check-ref-format` rules, as spec-wave checks them. A full ref is
/// taken for its name.
pub fn resolve_branch_name(value: Option<&str>, version: &str) -> Result<String, String> {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(auto_branch_name(version));
    };
    let branch = raw.strip_prefix("refs/heads/").unwrap_or(raw);
    let bad = |why: &str| Err(format!("{branch:?} is not a branch name: {why}"));
    if branch.is_empty() {
        return bad("it is empty");
    }
    if branch.len() > MAX_BRANCH_LENGTH {
        return bad("it is longer than 200 characters");
    }
    if branch
        .chars()
        .any(|c| c <= ' ' || c == '\u{7f}' || "~^:?*[\\".contains(c))
    {
        return bad("no space, control character or ~ ^ : ? * [ \\");
    }
    if branch.contains("..") {
        return bad("no \"..\"");
    }
    if branch.contains("@{") {
        return bad("no \"@{\"");
    }
    if branch == "@" {
        return bad("it cannot be \"@\" alone");
    }
    if branch.starts_with('/') || branch.ends_with('/') {
        return bad("it cannot start or end with \"/\"");
    }
    if branch.contains("//") {
        return bad("no \"//\"");
    }
    if branch.starts_with('-') {
        return bad("it cannot start with \"-\"");
    }
    if branch.ends_with('.') {
        return bad("it cannot end with \".\"");
    }
    if branch.eq_ignore_ascii_case("HEAD") {
        return bad("\"HEAD\" is reserved");
    }
    for part in branch.split('/') {
        if part.starts_with('.') {
            return bad("no part may start with \".\"");
        }
        if part.ends_with(".lock") {
            return bad("no part may end with \".lock\"");
        }
    }
    Ok(branch.to_string())
}

/// The pull request's title, and the subject of its one commit.
pub fn compose_pr_title(version: &str) -> String {
    format!("chore(spec-wave): atualiza arquivos do repo para v{version}")
}

/// A file of the commit and why it is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub path: String,
    pub reason: String,
}

/// The message of the one commit: it lists each file with its reason,
/// since it must explain itself in a `git log` with no pull request
/// beside it.
pub fn build_commit_message(version: &str, files: &[Sent]) -> String {
    let subject = compose_pr_title(version);
    if files.is_empty() {
        return format!("{subject}\n");
    }
    let body = files
        .iter()
        .map(|f| format!("- {} ({})", f.path, f.reason))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{subject}\n\n{body}\n")
}

/// Whether something travels in the pull request, and why.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decision {
    pub included: bool,
    pub reason: String,
}

fn decision(included: bool, reason: impl Into<String>) -> Decision {
    Decision {
        included,
        reason: reason.into(),
    }
}

/// Whether `.spec-wave.json` travels. Only when the base already
/// versions it: starting to version it is the project's decision, not a
/// side effect of an update. `force` is `--config-in-pr` /
/// `--no-config-in-pr`.
pub fn decide_config_in_pr(
    remote: Option<&str>,
    desired: Option<&str>,
    will_regenerate: bool,
    force: Option<bool>,
) -> Decision {
    if force == Some(false) {
        return decision(false, "--no-config-in-pr");
    }
    if desired.is_none_or(str::is_empty) && !will_regenerate {
        return decision(false, "sem conteúdo local para enviar");
    }
    if force == Some(true) {
        return if remote.is_some() {
            decision(true, "--config-in-pr")
        } else {
            decision(
                true,
                format!("--config-in-pr (passa a versionar o {CONFIG_FILE})"),
            )
        };
    }
    let Some(remote) = remote else {
        return decision(
            false,
            "não está versionado na base, segue apenas local (use --config-in-pr para versioná-lo)",
        );
    };
    if !will_regenerate && Some(remote) == desired {
        return decision(false, "já idêntico na base");
    }
    decision(true, "versionado na base e divergente do local")
}

/// Whether one file of a skill copy travels: the same rule, file by
/// file (Codex's copy is thirty files and a repository may version some).
pub fn decide_skill_in_pr(
    remote: Option<&str>,
    desired: Option<&str>,
    force: Option<bool>,
) -> Decision {
    if force == Some(false) {
        return decision(false, "--no-skill-in-pr");
    }
    if desired.is_none_or(str::is_empty) {
        return decision(false, "sem conteúdo local para enviar");
    }
    if force == Some(true) {
        return if remote.is_some() {
            decision(true, "--skill-in-pr")
        } else {
            decision(true, "--skill-in-pr (passa a versionar a skill)")
        };
    }
    let Some(remote) = remote else {
        return decision(
            false,
            "não está versionada na base, segue apenas local (use --skill-in-pr para versioná-la)",
        );
    };
    if Some(remote) == desired {
        return decision(false, "já idêntica na base");
    }
    decision(true, "versionada na base e divergente do local")
}

/// The labels an update did write, for the body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelsDone {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
}

/// What the body tells a reviewer.
#[derive(Debug, Clone, Default)]
pub struct Body<'a> {
    pub version: &'a str,
    pub base: &'a str,
    pub branch: &'a str,
    pub files: &'a [Sent],
    /// `None` when the file was left out of the update altogether.
    pub config: Option<&'a Decision>,
    pub labels: Option<&'a LabelsDone>,
    /// The agents whose copy is in the commit, and those whose copy was
    /// written on this machine only.
    pub skill_in_pr: &'a [String],
    pub skill_local: &'a [String],
}

fn ticked(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The pull request's description. It says two things the diff does not:
/// the labels are already applied on the base, and which skill copies
/// are not in the repository.
pub fn compose_pr_body(b: &Body) -> String {
    let (version, base, branch) = (b.version, b.base, b.branch);
    let mut l: Vec<String> = vec![
        format!("Atualização gerada por `spec-wave update` (CLI v{version})."),
        String::new(),
        format!("Base: `{base}` · Branch: `{branch}`"),
        String::new(),
        "## Arquivos do repositório".into(),
        String::new(),
    ];
    if b.files.is_empty() {
        l.push("_Nenhum._".into());
    } else {
        for f in b.files {
            l.push(format!("- `{}` — {}", f.path, f.reason));
        }
    }
    if let Some(config) = b.config {
        l.push(String::new());
        l.push(format!("## {CONFIG_FILE}"));
        l.push(String::new());
        l.push(if config.included {
            format!("Incluído neste PR — {}.", config.reason)
        } else {
            format!("**Fora** deste PR — {}.", config.reason)
        });
    }
    if let Some(labels) = b
        .labels
        .filter(|x| x.created.len() + x.updated.len() + x.removed.len() > 0)
    {
        l.push(String::new());
        l.push(format!(
            "## Labels — JÁ aplicadas em `{base}`, fora deste PR"
        ));
        l.push(String::new());
        l.push("Label é metadado do repositório e não pode ser versionada: estas mudanças já valem, com ou sem o merge deste PR.".into());
        l.push(String::new());
        if !labels.created.is_empty() {
            l.push(format!("- criadas: {}", ticked(&labels.created)));
        }
        if !labels.updated.is_empty() {
            l.push(format!("- atualizadas: {}", ticked(&labels.updated)));
        }
        if !labels.removed.is_empty() {
            l.push(format!(
                "- removidas (descontinuadas): {}",
                ticked(&labels.removed)
            ));
        }
    }
    if !b.skill_in_pr.is_empty() || !b.skill_local.is_empty() {
        l.push(String::new());
        l.push("## Skill dos agentes".into());
        l.push(String::new());
        if !b.skill_in_pr.is_empty() {
            l.push(format!(
                "Incluída neste PR, nos arquivos listados acima: {}. Esta cópia da skill é conteúdo do repositório — o merge em `{base}` é o que a entrega a quem clonar.",
                ticked(b.skill_in_pr)
            ));
        }
        if !b.skill_local.is_empty() {
            if !b.skill_in_pr.is_empty() {
                l.push(String::new());
            }
            l.push(format!(
                "Atualizada só na máquina local: {}. Esta cópia não é versionada no repositório e não faz parte deste PR.",
                ticked(b.skill_local)
            ));
        }
    }
    l.push(String::new());
    l.push("---".into());
    l.push(format!(
        "Depois do merge, `npx @spec-wave/cli@{version} update --dry-run` deve reportar tudo em dia."
    ));
    format!("{}\n", l.join("\n"))
}

/// How to drop the local copy of a file that also went in the pull
/// request. `git checkout -- <file>` restores the checked-out branch's
/// version, so the advice depends on which branch that is.
pub fn cleanup_hint(file: &str, base: &str, current: Option<&str>) -> String {
    let head = format!("The local {file} is now the same as the pull request's");
    if current == Some(base) {
        return format!(
            "{head}: after the merge, drop the local copy with `git checkout -- {file}` before `git pull`."
        );
    }
    let place = match current {
        Some(c) => format!("the checkout is on {c:?}, where"),
        None => "the checkout is on no branch, where".to_string(),
    };
    format!(
        "{head}; {place} `git checkout -- {file}` would restore an older version. After the merge, drop it on the base: `git switch {base} && git checkout -- {file}`."
    )
}

/// The title, the commit and the body of the pull request that removes
/// the flow's files (`uninstall --pr`). spec-wave deletes them on the
/// default branch, one commit a file; a pull request is agent-mux's.
pub fn uninstall_title() -> String {
    "chore(spec-wave): remove os arquivos do fluxo".to_string()
}

pub fn uninstall_message(paths: &[String]) -> String {
    let body = paths
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{}\n\n{body}\n", uninstall_title())
}

pub fn uninstall_body(base: &str, branch: &str, paths: &[String], labels: usize) -> String {
    let mut l: Vec<String> = vec![
        "Remoção gerada por `agent-mux project uninstall --pr`.".into(),
        String::new(),
        format!("Base: `{base}` · Branch: `{branch}`"),
        String::new(),
        "## Arquivos removidos".into(),
        String::new(),
    ];
    l.extend(paths.iter().map(|p| format!("- `{p}`")));
    if labels > 0 {
        l.push(String::new());
        l.push(format!(
            "## Labels — JÁ removidas em `{base}`, fora deste PR"
        ));
        l.push(String::new());
        l.push(format!(
            "{labels} label(s) do fluxo foram removidas do repositório, com ou sem o merge deste PR."
        ));
    }
    l.push(String::new());
    l.push("---".into());
    l.push("O GitHub Project (o board) não é apagado.".into());
    format!("{}\n", l.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_branch_name_is_checked_before_anything_is_asked() {
        assert_eq!(
            resolve_branch_name(None, "1.7.6").unwrap(),
            "spec-wave/update-v1.7.6"
        );
        assert_eq!(
            resolve_branch_name(Some("  "), "1.7.6").unwrap(),
            "spec-wave/update-v1.7.6"
        );
        assert_eq!(
            resolve_branch_name(Some("refs/heads/spec-wave/x"), "1").unwrap(),
            "spec-wave/x"
        );
        for bad in [
            "a b",
            "a..b",
            "a@{b",
            "@",
            "/a",
            "a/",
            "a//b",
            "-a",
            "a.",
            "head",
            "a/.b",
            "a.lock/b",
            "a~b",
            "a:b",
            "a\\b",
            "refs/heads/",
        ] {
            assert!(resolve_branch_name(Some(bad), "1").is_err(), "{bad}");
        }
        assert!(resolve_branch_name(Some(&"a".repeat(201)), "1").is_err());
    }

    #[test]
    fn the_file_travels_only_when_the_base_versions_it() {
        let d = |r, x, w, f| decide_config_in_pr(r, x, w, f);
        assert_eq!(
            d(Some("a"), Some("b"), false, Some(false)).reason,
            "--no-config-in-pr"
        );
        assert!(!d(None, None, false, None).included);
        assert_eq!(
            d(None, Some("b"), false, Some(true)).reason,
            "--config-in-pr (passa a versionar o .spec-wave.json)"
        );
        assert_eq!(
            d(Some("a"), Some("b"), false, Some(true)).reason,
            "--config-in-pr"
        );
        let local = d(None, Some("b"), true, None);
        assert!(!local.included && local.reason.starts_with("não está versionado na base"));
        assert_eq!(
            d(Some("a"), Some("a"), false, None).reason,
            "já idêntico na base"
        );
        // a regenerated file always differs: its date changes
        assert!(d(Some("a"), Some("a"), true, None).included);
        assert_eq!(
            d(Some("a"), Some("b"), false, None),
            Decision {
                included: true,
                reason: "versionado na base e divergente do local".into()
            }
        );

        let s = decide_skill_in_pr;
        assert_eq!(
            s(Some("a"), Some("b"), Some(false)).reason,
            "--no-skill-in-pr"
        );
        assert!(!s(Some("a"), None, None).included);
        assert_eq!(
            s(None, Some("b"), Some(true)).reason,
            "--skill-in-pr (passa a versionar a skill)"
        );
        assert!(!s(None, Some("b"), None).included);
        assert_eq!(s(Some("a"), Some("a"), None).reason, "já idêntica na base");
        assert!(s(Some("a"), Some("b"), None).included);
    }

    /// The texts as spec-wave 1.7.6's `composePrTitle`, `buildCommitMessage`
    /// and `composePrBody` render them (run with Node on 2026-12-03).
    #[test]
    fn the_commit_and_the_body_are_spec_waves() {
        let files = vec![
            Sent {
                path: ".github/workflows/qa.yml".into(),
                reason: "desatualizado".into(),
            },
            Sent {
                path: ".spec-wave.json".into(),
                reason: "versionado na base e divergente do local".into(),
            },
        ];
        assert_eq!(
            build_commit_message("1.7.6", &files),
            "chore(spec-wave): atualiza arquivos do repo para v1.7.6\n\n- .github/workflows/qa.yml (desatualizado)\n- .spec-wave.json (versionado na base e divergente do local)\n"
        );
        assert_eq!(
            build_commit_message("1.7.6", &[]),
            "chore(spec-wave): atualiza arquivos do repo para v1.7.6\n"
        );
        let config = Decision {
            included: true,
            reason: "versionado na base e divergente do local".into(),
        };
        let labels = LabelsDone {
            created: vec!["a".into()],
            updated: vec![],
            removed: vec!["b".into(), "c".into()],
        };
        let body = compose_pr_body(&Body {
            version: "1.7.6",
            base: "main",
            branch: "spec-wave/update-v1.7.6",
            files: &files,
            config: Some(&config),
            labels: Some(&labels),
            skill_in_pr: &["Claude Code".to_string()],
            skill_local: &["Cursor".to_string()],
        });
        assert_eq!(body, include_str!("testdata/update-pr-body.md"));
        let empty = compose_pr_body(&Body {
            version: "1.7.6",
            base: "main",
            branch: "b",
            ..Default::default()
        });
        assert_eq!(
            empty,
            "Atualização gerada por `spec-wave update` (CLI v1.7.6).\n\nBase: `main` · Branch: `b`\n\n## Arquivos do repositório\n\n_Nenhum._\n\n---\nDepois do merge, `npx @spec-wave/cli@1.7.6 update --dry-run` deve reportar tudo em dia.\n"
        );
    }

    #[test]
    fn the_hint_depends_on_the_branch_checked_out() {
        assert!(
            cleanup_hint(".spec-wave.json", "main", Some("main")).contains("before `git pull`")
        );
        let other = cleanup_hint(".spec-wave.json", "main", Some("work"));
        assert!(other.contains("\"work\"") && other.contains("git switch main"));
        assert!(cleanup_hint("f", "main", None).contains("on no branch"));
    }
}
