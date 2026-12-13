//! A new folder and its GitHub repository in one step: `agent-mux workspace
//! new <name>` and the form on the Workspaces Explorer (`N`).
//!
//! [`plan`] only reads (the folder, the login, whether the repository is
//! there) and is all that runs without the operator's yes; [`create`] makes
//! the folder, a git repository with one commit (a `README.md`), and the
//! GitHub repository with `origin` set and that commit pushed.
//!
//! Command lines probed with gh 2.98.0 on 2026-12-12 (`gh repo create --help`):
//! `gh repo create <owner>/<name> --private|--public [--description D]
//! --source <dir> --remote origin --push` creates the remote from a local
//! repository and pushes its commits; `gh repo view <owner>/<name> --json
//! name` fails for a repository that does not exist; `gh api user --jq
//! .login` is the authenticated login.

use crate::factory::deliver::Tools;
use std::path::{Path, PathBuf};
use std::process::Command;

/// GitHub's limit on a repository's name.
const NAME_MAX: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Private,
    Public,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Private => "private",
            Visibility::Public => "public",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Visibility::Private => Visibility::Public,
            Visibility::Public => Visibility::Private,
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Visibility::Private => "--private",
            Visibility::Public => "--public",
        }
    }
}

/// What the operator asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    /// The folder the new one is made in.
    pub parent: PathBuf,
    /// The folder's and the repository's name.
    pub name: String,
    /// The account or organization; `None` is the authenticated login.
    pub owner: Option<String>,
    pub visibility: Visibility,
    pub description: String,
}

/// What [`create`] will do, resolved by [`plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub dir: PathBuf,
    /// `owner/name`.
    pub repo: String,
    pub visibility: Visibility,
    pub description: String,
    /// The branch of the first commit.
    pub branch: String,
    /// True when `dir` is already there (and empty).
    pub dir_exists: bool,
    pub warnings: Vec<String>,
}

impl Plan {
    /// The plan as the lines shown before the operator's yes.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![
            format!(
                "folder      {}{}",
                self.dir.display(),
                if self.dir_exists {
                    " (there, empty)"
                } else {
                    " (new)"
                }
            ),
            format!(
                "git         a new repository on branch {} with one commit (README.md)",
                self.branch
            ),
            format!(
                "GitHub      {} ({}), set as origin, the commit pushed",
                self.repo,
                self.visibility.as_str()
            ),
        ];
        if !self.description.is_empty() {
            out.push(format!("description {}", self.description));
        }
        for w in &self.warnings {
            out.push(format!("warning     {w}"));
        }
        out
    }
}

/// What [`create`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub dir: PathBuf,
    pub repo: String,
    /// The repository's page, as gh printed it (empty when it printed none).
    pub url: String,
}

/// A failure of [`create`], with what was already made, so the operator
/// knows what is on disk and on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub error: String,
    pub done: Vec<String>,
    /// How to finish by hand, when the folder is ready and only GitHub failed.
    pub retry: Option<String>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)?;
        if !self.done.is_empty() {
            write!(f, "\nalready done: {}", self.done.join("; "))?;
        }
        if let Some(r) = &self.retry {
            write!(f, "\nto finish by hand: {r}")?;
        }
        Ok(())
    }
}

/// A repository name GitHub accepts: letters, digits, `.`, `-` and `_`.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a name is needed".into());
    }
    if name.len() > NAME_MAX {
        return Err(format!("a name has at most {NAME_MAX} characters"));
    }
    if name == "." || name == ".." {
        return Err(format!("{name:?} is not a name"));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
    {
        return Err(format!(
            "{bad:?} cannot be in a repository's name (letters, digits, '.', '-' and '_')"
        ));
    }
    if name.ends_with(".git") {
        return Err("a name cannot end in .git".into());
    }
    Ok(())
}

/// An account or organization name: letters, digits and single hyphens.
pub fn check_owner(owner: &str) -> Result<(), String> {
    let ok = !owner.is_empty()
        && owner.len() <= 39
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-')
        && !owner.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(format!("{owner:?} is not a GitHub account or organization"))
    }
}

/// Splits `owner/name` typed as the name; a bare name has no owner.
pub fn split_name(text: &str) -> (Option<String>, String) {
    match text.split_once('/') {
        Some((o, n)) => (Some(o.to_string()), n.to_string()),
        None => (None, text.to_string()),
    }
}

/// `~` and `~/…` as the home folder.
pub fn expand_home(text: &str) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if text == "~" {
        return home().unwrap_or_else(|| PathBuf::from(text));
    }
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(h) = home()
    {
        return h.join(rest);
    }
    PathBuf::from(text)
}

fn run(mut cmd: Command, what: &str) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {what}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{what}: {}",
            if stderr.is_empty() { stdout } else { stderr }
        ))
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0");
    run(c, &format!("git {}", args.first().copied().unwrap_or("")))
}

fn gh(tools: &Tools, cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(&tools.gh);
    c.args(args).current_dir(cwd).env("GH_PROMPT_DISABLED", "1");
    run(
        c,
        &format!(
            "gh {}",
            args.iter().take(2).copied().collect::<Vec<_>>().join(" ")
        ),
    )
}

/// Whether the folder has anything in it.
fn is_empty_dir(dir: &Path) -> Result<bool, String> {
    let mut entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    Ok(entries.next().is_none())
}

/// Reads everything [`create`] needs and writes nothing.
pub fn plan(tools: &Tools, req: &Request) -> Result<Plan, String> {
    check_name(&req.name)?;
    if let Some(o) = &req.owner {
        check_owner(o)?;
    }
    if !req.parent.is_dir() {
        return Err(format!("{} is not a folder", req.parent.display()));
    }
    let parent = req
        .parent
        .canonicalize()
        .map_err(|e| format!("cannot read {}: {e}", req.parent.display()))?;
    let dir = parent.join(&req.name);
    let dir_exists = dir.exists();
    if dir_exists {
        if !dir.is_dir() {
            return Err(format!("{} is there and is not a folder", dir.display()));
        }
        if !is_empty_dir(&dir)? {
            return Err(format!(
                "{} is there and is not empty; nothing was changed",
                dir.display()
            ));
        }
    }

    let mut warnings = Vec::new();
    if let Ok(top) = git(&parent, &["rev-parse", "--show-toplevel"]) {
        warnings.push(format!(
            "{} is inside the git repository at {top}, which will see the new folder as untracked",
            parent.display()
        ));
    }

    let owner = match &req.owner {
        Some(o) => o.clone(),
        None => {
            let login = gh(tools, &parent, &["api", "user", "--jq", ".login"])
                .map_err(|e| format!("cannot read your GitHub login ({e}); run `gh auth login`"))?;
            check_owner(&login).map_err(|_| format!("gh answered an odd login: {login:?}"))?;
            login
        }
    };
    let repo = format!("{owner}/{}", req.name);
    if gh(tools, &parent, &["repo", "view", &repo, "--json", "name"]).is_ok() {
        return Err(format!("{repo} is already on GitHub; nothing was changed"));
    }

    let branch = git(&parent, &["config", "--get", "init.defaultBranch"])
        .ok()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "main".into());

    Ok(Plan {
        dir,
        repo,
        visibility: req.visibility,
        description: req.description.trim().to_string(),
        branch,
        dir_exists,
        warnings,
    })
}

/// The `README.md` of the first commit.
pub fn readme(name: &str, description: &str) -> String {
    if description.is_empty() {
        format!("# {name}\n")
    } else {
        format!("# {name}\n\n{description}\n")
    }
}

/// The arguments of the `gh repo create` call.
pub fn create_args(plan: &Plan) -> Vec<String> {
    let mut args = vec![
        "repo".to_string(),
        "create".into(),
        plan.repo.clone(),
        plan.visibility.flag().into(),
    ];
    if !plan.description.is_empty() {
        args.push("--description".into());
        args.push(plan.description.clone());
    }
    args.extend([
        "--source".into(),
        plan.dir.display().to_string(),
        "--remote".into(),
        "origin".into(),
        "--push".into(),
    ]);
    args
}

/// Makes what the plan says. A folder that appeared, or filled up, since the
/// plan is refused before anything is written.
pub fn create(tools: &Tools, plan: &Plan) -> Result<Created, Failure> {
    let mut done: Vec<String> = Vec::new();
    let fail = |error: String, done: &[String], retry: Option<String>| Failure {
        error,
        done: done.to_vec(),
        retry,
    };

    if plan.dir.exists() {
        match is_empty_dir(&plan.dir) {
            Ok(true) => {}
            Ok(false) => {
                return Err(fail(
                    format!(
                        "{} is no longer empty; nothing was changed",
                        plan.dir.display()
                    ),
                    &done,
                    None,
                ));
            }
            Err(e) => return Err(fail(e, &done, None)),
        }
    } else {
        std::fs::create_dir(&plan.dir).map_err(|e| {
            fail(
                format!("cannot create {}: {e}", plan.dir.display()),
                &done,
                None,
            )
        })?;
        done.push(format!("created {}", plan.dir.display()));
    }

    let name = plan.repo.rsplit('/').next().unwrap_or(&plan.repo);
    let steps: [(&[&str], &str); 3] = [
        (&["init", "-b", &plan.branch], "git repository started"),
        (&["add", "README.md"], ""),
        (&["commit", "-m", "Initial commit"], "first commit made"),
    ];
    for (i, (args, note)) in steps.iter().enumerate() {
        if i == 1 {
            let file = plan.dir.join("README.md");
            std::fs::write(&file, readme(name, &plan.description))
                .map_err(|e| fail(format!("cannot write {}: {e}", file.display()), &done, None))?;
        }
        git(&plan.dir, args).map_err(|e| fail(e, &done, None))?;
        if !note.is_empty() {
            done.push((*note).to_string());
        }
    }

    let args = create_args(plan);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = gh(tools, &plan.dir, &refs).map_err(|e| {
        let retry = format!("gh {}", shell_join(&args));
        fail(e, &done, Some(retry))
    })?;
    let url = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("https://"))
        .unwrap_or("")
        .to_string();
    Ok(Created {
        dir: plan.dir.clone(),
        repo: plan.repo.clone(),
        url,
    })
}

/// Arguments as one shell line, quoting what needs it.
fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c))
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in `gh` that records its calls: the login is `octo`, a
    /// repository named `taken` exists, and `repo create` prints a URL.
    pub(crate) fn fake_gh(dir: &Path) -> Tools {
        let log = dir.join("gh.log");
        let script = dir.join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" >> {log}\n\
                 case \"$1 $2\" in\n\
                 'api user') echo octo ;;\n\
                 'repo view') case \"$3\" in */taken) echo '{{}}' ;; *) echo 'not found' >&2; exit 1 ;; esac ;;\n\
                 'repo create') case \"$3\" in */boom) echo 'name already exists' >&2; exit 1 ;; *) echo \"https://github.com/$3\" ;; esac ;;\n\
                 esac\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tools {
            gh: script.display().to_string(),
        }
    }

    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("gh.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn identity() {
        // commits in tests need an identity whatever the machine's config
        unsafe {
            std::env::set_var("GIT_AUTHOR_NAME", "t");
            std::env::set_var("GIT_AUTHOR_EMAIL", "t@example.com");
            std::env::set_var("GIT_COMMITTER_NAME", "t");
            std::env::set_var("GIT_COMMITTER_EMAIL", "t@example.com");
        }
    }

    fn req(parent: &Path, name: &str) -> Request {
        Request {
            parent: parent.to_path_buf(),
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn names_follow_githubs_rules() {
        assert!(check_name("my-app_2.0").is_ok());
        for bad in ["", ".", "..", "a b", "a/b", "x.git", "é"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"a".repeat(101)).is_err());
        assert!(check_owner("my-org").is_ok());
        for bad in ["", "-a", "a-", "a_b", "a/b"] {
            assert!(check_owner(bad).is_err(), "{bad:?}");
        }
        assert_eq!(split_name("org/app"), (Some("org".into()), "app".into()));
        assert_eq!(split_name("app"), (None, "app".into()));
    }

    #[test]
    fn a_plan_reads_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let tools = fake_gh(tmp.path());
        let p = plan(&tools, &req(&ws, "app")).unwrap();
        assert_eq!(p.repo, "octo/app");
        assert!(p.dir.ends_with("ws/app"));
        assert!(!p.dir_exists);
        assert!(!p.dir.exists(), "a plan creates no folder");
        assert_eq!(
            calls(tmp.path()),
            ["api user --jq .login", "repo view octo/app --json name"]
        );
        assert!(p.lines().iter().any(|l| l.contains("octo/app (private)")));
    }

    #[test]
    fn a_plan_refuses_what_is_already_there() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("full")).unwrap();
        std::fs::write(ws.join("full/a"), "x").unwrap();
        std::fs::create_dir(ws.join("empty")).unwrap();
        let tools = fake_gh(tmp.path());
        let e = plan(&tools, &req(&ws, "full")).unwrap_err();
        assert!(e.contains("not empty"), "{e}");
        assert!(calls(tmp.path()).is_empty(), "refused before any call");
        let e = plan(&tools, &req(&ws, "taken")).unwrap_err();
        assert!(e.contains("already on GitHub"), "{e}");
        assert!(plan(&tools, &req(&ws, "empty")).unwrap().dir_exists);
        let e = plan(&tools, &req(&tmp.path().join("nowhere"), "app")).unwrap_err();
        assert!(e.contains("not a folder"), "{e}");
        // an owner that was given is not asked of gh
        let mut r = req(&ws, "app");
        r.owner = Some("my-org".into());
        assert_eq!(plan(&tools, &r).unwrap().repo, "my-org/app");
    }

    #[test]
    fn create_makes_the_folder_the_commit_and_the_repository() {
        identity();
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let tools = fake_gh(tmp.path());
        let mut r = req(&ws, "app");
        r.visibility = Visibility::Public;
        r.description = "A thing".into();
        let p = plan(&tools, &r).unwrap();
        let made = create(&tools, &p).unwrap();
        assert_eq!(made.url, "https://github.com/octo/app");
        assert_eq!(
            std::fs::read_to_string(p.dir.join("README.md")).unwrap(),
            "# app\n\nA thing\n"
        );
        assert_eq!(
            git(&p.dir, &["log", "--format=%s"]).unwrap(),
            "Initial commit"
        );
        assert_eq!(git(&p.dir, &["status", "--porcelain"]).unwrap(), "");
        assert_eq!(
            git(&p.dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(),
            p.branch
        );
        let last = calls(tmp.path()).pop().unwrap();
        assert_eq!(
            last,
            format!(
                "repo create octo/app --public --description A thing --source {} --remote origin --push",
                p.dir.display()
            )
        );
    }

    #[test]
    fn a_github_failure_says_what_is_on_disk_and_how_to_finish() {
        identity();
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let tools = fake_gh(tmp.path());
        let p = plan(&tools, &req(&ws, "boom")).unwrap();
        let f = create(&tools, &p).unwrap_err();
        assert!(f.error.contains("name already exists"), "{f}");
        assert!(f.done.iter().any(|d| d.contains("first commit")), "{f}");
        assert!(
            f.retry
                .as_deref()
                .unwrap()
                .starts_with("gh repo create octo/boom --private"),
            "{f}"
        );
        assert!(p.dir.join(".git").is_dir(), "the folder is kept");
    }

    #[test]
    fn create_refuses_a_folder_that_filled_up_since_the_plan() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let tools = fake_gh(tmp.path());
        let p = plan(&tools, &req(&ws, "app")).unwrap();
        std::fs::create_dir(&p.dir).unwrap();
        std::fs::write(p.dir.join("mine"), "x").unwrap();
        let f = create(&tools, &p).unwrap_err();
        assert!(f.error.contains("no longer empty"), "{f}");
        assert!(!p.dir.join(".git").exists());
    }
}
