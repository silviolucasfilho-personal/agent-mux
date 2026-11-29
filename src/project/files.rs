//! The files spec-wave's `init` puts in a repository (spec §42.13): its
//! workflows, its two issue templates and the scaffold of
//! `tech_context.yml`.
//!
//! spec-wave commits them through GitHub's API. agent-mux writes them in
//! the checkout, as it writes `.spec-wave.json`, and the operator commits
//! them. **A file that is there is not replaced** unless that is asked
//! for: one that differs from the template is said and left, and
//! `project files --update` or `project update` brings it up to date
//! (spec §43.7), in the checkout as well. `tech_context.yml` is the
//! team's and is never replaced.
//!
//! The templates are spec-wave-cli 1.7.6's, the version `project init`
//! writes in the file, copied under `spec_wave_templates/`; their one
//! placeholder, `{{CLI_VERSION}}`, pins the CLI the workflows run
//! (`lib/templates.mjs`). Which role gets which file is `setup/files.mjs`
//! (`repoFilesFor`): a code repository gets only the two dispatchers.

use super::config::Role;
use super::init::CLI_VERSION;
use std::path::Path;

macro_rules! template {
    ($path:literal) => {
        include_str!(concat!("spec_wave_templates/", $path))
    };
}

/// spec-wave's `WORKFLOW_FILES`, in its order.
const WORKFLOWS: [(&str, &str); 10] = [
    ("generate-bug.yml", template!("workflows/generate-bug.yml")),
    (
        "generate-plan.yml",
        template!("workflows/generate-plan.yml"),
    ),
    ("critique.yml", template!("workflows/critique.yml")),
    (
        "generate-spec.yml",
        template!("workflows/generate-spec.yml"),
    ),
    ("validate.yml", template!("workflows/validate.yml")),
    ("decompose.yml", template!("workflows/decompose.yml")),
    (
        "generate-qa-plan.yml",
        template!("workflows/generate-qa-plan.yml"),
    ),
    ("code-review.yml", template!("workflows/code-review.yml")),
    ("qa.yml", template!("workflows/qa.yml")),
    ("pr-events.yml", template!("workflows/pr-events.yml")),
];

/// spec-wave's `CODE_WORKFLOW_FILES`: the dispatchers of a code repository.
const CODE_WORKFLOWS: [(&str, &str); 2] = [
    (
        "code-review.yml",
        template!("workflows/code/code-review.yml"),
    ),
    ("qa.yml", template!("workflows/code/qa.yml")),
];

const ISSUE_TEMPLATES: [(&str, &str); 2] = [
    ("plan-template.md", template!("issue/plan-template.md")),
    ("spec-template.md", template!("issue/spec-template.md")),
];

/// Where the technical context is, in the hub.
pub const TECH_CONTEXT: &str = ".github/config/tech_context.yml";

/// spec-wave's `renderTemplate` for the one placeholder it defines.
fn render(template: &str) -> String {
    template.replace("{{CLI_VERSION}}", CLI_VERSION)
}

/// What is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    /// The workflows and, in a hub, the issue templates.
    pub workflows: bool,
    /// The scaffold of `tech_context.yml` (a hub's).
    pub tech_context: bool,
}

/// A file of the set and what would be done with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePlan {
    /// Repository-relative.
    pub path: String,
    pub content: String,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It is not there: it is written.
    Write,
    /// It is there and is the template.
    Same,
    /// It is there and differs: left as it is.
    Differs,
    /// A file the team edits (`tech_context.yml`) is there: left as it is.
    Kept,
}

/// The files a role gets, as spec-wave's `repoFilesFor` lists them, then
/// the scaffold.
pub fn wanted(role: Role, want: Want) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = Vec::new();
    if want.workflows {
        if role == Role::Code {
            for (name, text) in CODE_WORKFLOWS {
                out.push((format!(".github/workflows/{name}"), render(text), false));
            }
        } else {
            for (name, text) in ISSUE_TEMPLATES {
                out.push((
                    format!(".github/ISSUE_TEMPLATE/{name}"),
                    render(text),
                    false,
                ));
            }
            for (name, text) in WORKFLOWS {
                out.push((format!(".github/workflows/{name}"), render(text), false));
            }
        }
    }
    // the technical context is the hub's: its prompts read it there
    if want.tech_context && role != Role::Code {
        out.push((
            TECH_CONTEXT.to_string(),
            render(template!("config/tech_context.yml")),
            true,
        ));
    }
    out
}

/// Reads the checkout and says what each file would be. Writes nothing.
pub fn plan(root: &Path, role: Role, want: Want) -> Vec<FilePlan> {
    wanted(role, want)
        .into_iter()
        .map(|(path, content, team_file)| {
            let state = match std::fs::read_to_string(root.join(&path)) {
                Err(_) if !root.join(&path).exists() => State::Write,
                // there and not readable as text: not ours to replace
                Err(_) => State::Differs,
                Ok(_) if team_file => State::Kept,
                Ok(have) if have == content => State::Same,
                Ok(_) => State::Differs,
            };
            FilePlan {
                path,
                content,
                state,
            }
        })
        .collect()
}

/// The plan for a reader.
pub fn plan_lines(files: &[FilePlan]) -> Vec<String> {
    let mut out = Vec::new();
    for f in files {
        out.push(format!(
            "  {:<9} {}",
            match f.state {
                State::Write => "write",
                State::Same => "there",
                State::Differs => "differs",
                State::Kept => "kept",
            },
            match f.state {
                State::Differs => format!(
                    "{} (it is not the template of spec-wave {CLI_VERSION}: left as it is; --update replaces it)",
                    f.path
                ),
                State::Kept => format!("{} (yours: never replaced)", f.path),
                _ => f.path.clone(),
            }
        ));
    }
    out
}

/// Writes the files of the plan that are not there. A file that appeared
/// since the plan is left: it is created only when absent.
pub fn write(root: &Path, files: &[FilePlan]) -> Result<Vec<String>, String> {
    write_with(root, files, false)
}

/// [`write`], and with `replace` a file that is not the template is
/// brought up to date too (`project files --update`, `project update`):
/// the workflows and the issue templates are spec-wave's, which is why
/// its own `update` replaces them. A file the team edits
/// ([`State::Kept`]) is never one of them. The file is read again first:
/// one that changed since the plan is left as it is.
pub fn write_with(root: &Path, files: &[FilePlan], replace: bool) -> Result<Vec<String>, String> {
    use std::io::Write as _;
    let mut written = Vec::new();
    for f in files {
        let at = root.join(&f.path);
        match f.state {
            State::Write => {
                if let Some(dir) = at.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&at)
                {
                    Ok(mut file) => {
                        file.write_all(f.content.as_bytes())
                            .map_err(|e| format!("{}: {e}", at.display()))?;
                        written.push(f.path.clone());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("{}: {e}", at.display())),
                }
            }
            State::Differs if replace => {
                // only a regular file that still differs: never through
                // a link, and never one that became the template
                let regular = std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_file());
                if !regular || std::fs::read_to_string(&at).is_ok_and(|have| have == f.content) {
                    continue;
                }
                std::fs::write(&at, &f.content).map_err(|e| format!("{}: {e}", at.display()))?;
                written.push(f.path.clone());
            }
            _ => {}
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Want = Want {
        workflows: true,
        tech_context: true,
    };

    #[test]
    fn a_hub_gets_the_templates_the_workflows_and_the_scaffold_a_code_repository_two() {
        let hub: Vec<String> = wanted(Role::Hub, ALL).into_iter().map(|f| f.0).collect();
        assert_eq!(hub.len(), 13);
        assert_eq!(hub[0], ".github/ISSUE_TEMPLATE/plan-template.md");
        assert_eq!(hub[2], ".github/workflows/generate-bug.yml");
        assert_eq!(hub[12], TECH_CONTEXT);
        let code: Vec<String> = wanted(Role::Code, ALL).into_iter().map(|f| f.0).collect();
        assert_eq!(
            code,
            [
                ".github/workflows/code-review.yml",
                ".github/workflows/qa.yml"
            ]
        );
        // only the scaffold, or nothing
        let scaffold = Want {
            workflows: false,
            tech_context: true,
        };
        assert_eq!(wanted(Role::Hub, scaffold).len(), 1);
        assert!(wanted(Role::Code, scaffold).is_empty());
        // the placeholder is the CLI's version, and Actions' own braces stay
        for (path, text, _) in wanted(Role::Hub, ALL)
            .into_iter()
            .chain(wanted(Role::Code, ALL))
        {
            assert!(!text.contains("{{CLI_VERSION}}"), "{path}");
            assert!(!text.trim().is_empty(), "{path}");
        }
        let spec = &wanted(Role::Hub, ALL)[5];
        assert_eq!(spec.0, ".github/workflows/generate-spec.yml");
        assert!(
            spec.1.contains(&format!("@spec-wave/cli@{CLI_VERSION}")),
            "{}",
            spec.1
        );
        assert!(spec.1.contains("${{ secrets.GITHUB_TOKEN }}"));
    }

    #[test]
    fn only_what_is_not_there_is_written_and_nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
        std::fs::create_dir_all(root.join(".github/config")).unwrap();
        let same = wanted(Role::Hub, ALL)
            .into_iter()
            .find(|f| f.0.ends_with("/qa.yml"))
            .unwrap();
        std::fs::write(root.join(&same.0), &same.1).unwrap();
        std::fs::write(root.join(".github/workflows/validate.yml"), "name: mine\n").unwrap();
        std::fs::write(root.join(TECH_CONTEXT), "stack: ours\n").unwrap();

        let files = plan(root, Role::Hub, ALL);
        let state = |suffix: &str| {
            files
                .iter()
                .find(|f| f.path.ends_with(suffix))
                .unwrap()
                .state
        };
        assert_eq!(state("/qa.yml"), State::Same);
        assert_eq!(state("/validate.yml"), State::Differs);
        assert_eq!(state("tech_context.yml"), State::Kept);
        assert_eq!(state("/generate-spec.yml"), State::Write);
        let said = plan_lines(&files).join("\n");
        assert!(
            said.contains("differs   .github/workflows/validate.yml (it is not the template"),
            "{said}"
        );
        assert!(
            said.contains("kept      .github/config/tech_context.yml (yours: never replaced)"),
            "{said}"
        );
        // a plan writes nothing
        assert!(!root.join(".github/workflows/generate-spec.yml").exists());

        let written = write(root, &files).unwrap();
        assert_eq!(written.len(), 13 - 3, "{written:?}");
        assert!(
            root.join(".github/ISSUE_TEMPLATE/spec-template.md")
                .is_file()
        );
        // what was there is as it was
        assert_eq!(
            std::fs::read_to_string(root.join(".github/workflows/validate.yml")).unwrap(),
            "name: mine\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(TECH_CONTEXT)).unwrap(),
            "stack: ours\n"
        );
        // a second run has nothing to write
        let again = plan(root, Role::Hub, ALL);
        assert!(again.iter().all(|f| f.state != State::Write));
        assert!(write(root, &again).unwrap().is_empty());
    }
}
