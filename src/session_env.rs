//! Environment variables the operator adds to sessions.
//!
//! Two kinds:
//! - **Saved** variables live in `profiles.toml` and reach every session
//!   agent-mux starts from then on: `[env]` for every session, and
//!   `[profile_env."<profile name>"]` for the sessions of one profile (one
//!   harness), whose value wins over `[env]`'s.
//! - **Launch** variables are typed in the New session dialog for one
//!   session. They win over the saved ones, travel with the session's saved
//!   entry (`SavedSession.env`) so a restart keeps them, and are written to
//!   `profiles.toml` only when the dialog's *Remember* says so.
//!
//! agent-mux's own variables are set after these, so a name agent-mux uses
//! for itself (`AGENT_MUX_*`) is refused rather than silently overridden.
//!
//! The file is changed by editing the one table's lines in place
//! (`write`): every other line, comment and table is left byte for byte,
//! and the result is parsed again and compared with what was asked before
//! it replaces the file. A layout the edit cannot follow (an inline
//! `env = { … }`, a value over several lines) is refused with a message
//! saying to edit the file by hand.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::Config;

/// Variable name → value, in name order.
pub type Vars = BTreeMap<String, String>;

/// The `[env]` and `[profile_env.*]` tables of `profiles.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedEnv {
    /// Every session.
    pub all: Vars,
    /// The sessions of one profile, by profile name.
    pub profiles: BTreeMap<String, Vars>,
}

/// Where a saved variable applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    All,
    Profile(String),
}

impl Scope {
    /// How the scope is named to the operator.
    pub fn label(&self) -> String {
        match self {
            Scope::All => "all sessions".into(),
            Scope::Profile(name) => format!("{name} sessions"),
        }
    }
}

impl SavedEnv {
    pub fn from_config(cfg: &Config) -> Self {
        SavedEnv {
            all: cfg.env.clone(),
            profiles: cfg.profile_env.clone(),
        }
    }

    /// The tables of `path`; a file that does not exist has none.
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            return Ok(SavedEnv::default());
        }
        let text = std::fs::read_to_string(path)?;
        let cfg =
            crate::config::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Ok(SavedEnv::from_config(&cfg))
    }

    /// What a session of `profile` gets: `[env]`, then the profile's own
    /// table over it.
    pub fn for_profile(&self, profile: &str) -> Vars {
        let mut vars = self.all.clone();
        if let Some(own) = self.profiles.get(profile) {
            vars.extend(own.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        vars
    }

    /// The table of one scope.
    pub fn scope(&self, scope: &Scope) -> Vars {
        match scope {
            Scope::All => self.all.clone(),
            Scope::Profile(name) => self.profiles.get(name).cloned().unwrap_or_default(),
        }
    }

    fn scope_mut(&mut self, scope: &Scope) -> &mut Vars {
        match scope {
            Scope::All => &mut self.all,
            Scope::Profile(name) => self.profiles.entry(name.clone()).or_default(),
        }
    }

    /// Whether nothing is saved anywhere.
    pub fn is_empty(&self) -> bool {
        self.all.is_empty() && self.profiles.values().all(|v| v.is_empty())
    }
}

/// The file saved variables are written to: the `profiles.toml` agent-mux
/// read, else `~/.agent-mux/profiles.toml`.
pub fn config_file(loaded_from: Option<&Path>) -> Option<PathBuf> {
    loaded_from.map(Path::to_path_buf).or_else(default_file)
}

pub fn default_file() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".agent-mux").join("profiles.toml"))
}

/// A variable name a shell would accept, and not one of agent-mux's own.
pub fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(format!(
            "{name:?} is not a variable name (letters, digits and _, not starting with a digit)"
        ));
    }
    if name.starts_with("AGENT_MUX_") {
        return Err(format!(
            "{name} is agent-mux's own variable and cannot be set"
        ));
    }
    Ok(())
}

/// `KEY=VALUE` assignments separated by spaces, as a shell reads them: a
/// value with spaces is quoted (`'…'` or `"…"`), and `\` escapes the next
/// character outside single quotes. A later assignment of the same name
/// wins.
pub fn parse_assignments(text: &str) -> Result<Vars, String> {
    let mut vars = Vars::new();
    for word in words(text)? {
        let Some((name, value)) = word.split_once('=') else {
            return Err(format!("{word:?} is not NAME=VALUE"));
        };
        check_name(name)?;
        vars.insert(name.to_string(), value.to_string());
    }
    Ok(vars)
}

/// Names separated by spaces or commas (`unset`).
pub fn parse_names(text: &str) -> Result<Vec<String>, String> {
    let names: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for n in &names {
        check_name(n)?;
    }
    Ok(names)
}

fn words(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err("a ' is not closed".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c) => cur.push(c),
                            None => return Err("a \" is not closed".into()),
                        },
                        Some(c) => cur.push(c),
                        None => return Err("a \" is not closed".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(c) = chars.next() {
                    cur.push(c);
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// Sets and removes variables of one scope in `path` (created when
/// missing, readable by its owner only), and answers the tables as the
/// file now has them. Nothing is written when nothing changes.
pub fn write(path: &Path, scope: &Scope, set: &Vars, unset: &[String]) -> anyhow::Result<SavedEnv> {
    let exists = path.exists();
    let text = if exists {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };
    let current = if exists {
        SavedEnv::from_config(
            &crate::config::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
        )
    } else {
        SavedEnv::default()
    };
    let mut wanted = current.clone();
    {
        let table = wanted.scope_mut(scope);
        for (k, v) in set {
            table.insert(k.clone(), v.clone());
        }
        for k in unset {
            table.remove(k);
        }
    }
    // an empty table read back is no table: compare like with like
    wanted.profiles.retain(|_, v| !v.is_empty());
    let mut current_cmp = current.clone();
    current_cmp.profiles.retain(|_, v| !v.is_empty());
    if wanted == current_cmp {
        return Ok(current);
    }
    let text = if exists || !set.is_empty() {
        edit_text(&text, scope, set, unset)
    } else {
        text
    };
    let text = if exists {
        text
    } else {
        format!("# agent-mux configuration (docs/configuration.md).\n{text}")
    };
    let mut back = SavedEnv::from_config(&crate::config::parse(&text).map_err(|e| {
        anyhow::anyhow!(
            "could not change {} by itself ({e}); edit its [env] tables by hand",
            path.display()
        )
    })?);
    back.profiles.retain(|_, v| !v.is_empty());
    if back != wanted {
        anyhow::bail!(
            "could not change {} by itself; edit its [env] tables by hand",
            path.display()
        );
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, &text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if exists {
            std::fs::metadata(path)?.permissions().mode()
        } else {
            0o600
        };
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(back)
}

/// The table header of a scope, as written.
fn header(scope: &Scope) -> String {
    match scope {
        Scope::All => "[env]".into(),
        Scope::Profile(name) => format!("[profile_env.{}]", key(name)),
    }
}

/// A TOML key: bare when it can be, else a quoted string.
fn key(name: &str) -> String {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        name.to_string()
    } else {
        quote(name)
    }
}

/// A TOML basic string.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A table header line, its spaces removed, or `None`.
fn header_of(line: &str) -> Option<String> {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return None;
    }
    // the header ends at the last `]` before a comment
    let body = match t.find('#') {
        Some(i) if !t[..i].contains('"') => &t[..i],
        _ => t,
    };
    let end = body.rfind(']')?;
    Some(
        body[..=end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect(),
    )
}

/// The variable a `NAME = value` line sets.
fn line_key(line: &str) -> Option<String> {
    let t = line.trim_start();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let (k, _) = t.split_once('=')?;
    let k = k.trim();
    let k = k
        .strip_prefix('"')
        .and_then(|k| k.strip_suffix('"'))
        .or_else(|| k.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')))
        .unwrap_or(k);
    Some(k.to_string())
}

fn edit_text(text: &str, scope: &Scope, set: &Vars, unset: &[String]) -> String {
    let wanted_header: String = header(scope)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| header_of(l).as_deref() == Some(wanted_header.as_str()));
    let assign = |k: &str, v: &str| format!("{k} = {}", quote(v));
    let mut out: Vec<String> = Vec::new();
    match start {
        Some(start) => {
            let end = lines[start + 1..]
                .iter()
                .position(|l| header_of(l).is_some())
                .map(|i| start + 1 + i)
                .unwrap_or(lines.len());
            out.extend(lines[..=start].iter().map(|l| l.to_string()));
            let mut done = std::collections::BTreeSet::new();
            let mut body: Vec<String> = Vec::new();
            for l in &lines[start + 1..end] {
                match line_key(l) {
                    Some(k) if unset.contains(&k) => {}
                    Some(k) if set.contains_key(&k) => {
                        if done.insert(k.clone()) {
                            body.push(assign(&k, &set[&k]));
                        }
                    }
                    _ => body.push(l.to_string()),
                }
            }
            // new names go after the table's last line that is not blank
            let at = body
                .iter()
                .rposition(|l| !l.trim().is_empty())
                .map(|i| i + 1)
                .unwrap_or(0);
            let added: Vec<String> = set
                .iter()
                .filter(|(k, _)| !done.contains(*k))
                .map(|(k, v)| assign(k, v))
                .collect();
            body.splice(at..at, added);
            out.extend(body);
            out.extend(lines[end..].iter().map(|l| l.to_string()));
        }
        None => {
            out.extend(lines.iter().map(|l| l.to_string()));
            if !set.is_empty() {
                if out.last().is_some_and(|l| !l.trim().is_empty()) {
                    out.push(String::new());
                }
                out.push(header(scope));
                out.extend(set.iter().map(|(k, v)| assign(k, v)));
            }
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// `agent-mux env …`.
pub fn cli(args: &[String]) -> anyhow::Result<()> {
    const USAGE: &str = "\
agent-mux env ls [--profile P]                 list saved variables
agent-mux env set [--profile P] NAME=VALUE...  save variables for new sessions
agent-mux env unset [--profile P] NAME...      remove saved variables

Saved variables reach every session agent-mux starts from then on; with
--profile, only the sessions of that profile (a profile's name, or a
harness such as claude or codex). They live in profiles.toml ([env] and
[profile_env.\"<profile>\"]) as plain text.";
    let mut it = args.iter();
    let verb = it.next().map(String::as_str);
    let mut profile: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--profile" | "-p" => {
                profile = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--profile needs a name"))?
                        .clone(),
                )
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => rest.push(a.clone()),
        }
    }
    let cfg = crate::config::load()?;
    let path =
        config_file(cfg.loaded_from.as_deref()).ok_or_else(|| anyhow::anyhow!("no home folder"))?;
    let scope = match &profile {
        Some(p) => Scope::Profile(resolve_profile(&cfg.profiles, p)?),
        None => Scope::All,
    };
    match verb {
        Some("ls") | Some("list") | None => {
            let saved = SavedEnv::read(&path)?;
            let mut tables: Vec<(Scope, Vars)> = Vec::new();
            match &profile {
                Some(_) => tables.push((scope.clone(), saved.scope(&scope))),
                None => {
                    tables.push((Scope::All, saved.all.clone()));
                    for (name, vars) in &saved.profiles {
                        tables.push((Scope::Profile(name.clone()), vars.clone()));
                    }
                }
            }
            if tables.iter().all(|(_, v)| v.is_empty()) {
                println!("no saved variables ({})", path.display());
                return Ok(());
            }
            for (scope, vars) in tables.iter().filter(|(_, v)| !v.is_empty()) {
                println!("{}:", scope.label());
                for (k, v) in vars {
                    println!("  {k}={v}");
                }
            }
            println!("({})", path.display());
        }
        Some("set") => {
            if rest.is_empty() {
                anyhow::bail!("set needs NAME=VALUE");
            }
            let mut vars = Vars::new();
            for word in &rest {
                let Some((name, value)) = word.split_once('=') else {
                    anyhow::bail!("{word:?} is not NAME=VALUE");
                };
                check_name(name).map_err(|e| anyhow::anyhow!(e))?;
                vars.insert(name.to_string(), value.to_string());
            }
            write(&path, &scope, &vars, &[])?;
            let names: Vec<&str> = vars.keys().map(String::as_str).collect();
            println!(
                "saved {} for {} in {}; new sessions get it",
                names.join(", "),
                scope.label(),
                path.display()
            );
        }
        Some("unset") | Some("rm") => {
            if rest.is_empty() {
                anyhow::bail!("unset needs a NAME");
            }
            let names = parse_names(&rest.join(" ")).map_err(|e| anyhow::anyhow!(e))?;
            let before = SavedEnv::read(&path)?.scope(&scope);
            let missing: Vec<&str> = names
                .iter()
                .filter(|n| !before.contains_key(*n))
                .map(String::as_str)
                .collect();
            write(&path, &scope, &Vars::new(), &names)?;
            if !missing.is_empty() {
                println!("not saved for {}: {}", scope.label(), missing.join(", "));
            }
            let removed: Vec<&str> = names
                .iter()
                .filter(|n| before.contains_key(*n))
                .map(String::as_str)
                .collect();
            if !removed.is_empty() {
                println!("removed {} from {}", removed.join(", "), scope.label());
            }
        }
        Some(other) => anyhow::bail!("unknown verb {other}\n{USAGE}"),
    }
    Ok(())
}

/// A profile named by its name (any case) or by its harness.
pub fn resolve_profile(
    profiles: &[crate::config::Profile],
    wanted: &str,
) -> anyhow::Result<String> {
    if let Some(p) = profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(wanted))
    {
        return Ok(p.name.clone());
    }
    if let Some(h) = crate::harness::Harness::detect(wanted)
        && let Some(p) = profiles
            .iter()
            .find(|p| crate::harness::Harness::detect(&p.command) == Some(h))
    {
        return Ok(p.name.clone());
    }
    let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
    anyhow::bail!("no profile {wanted:?}; profiles: {}", names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn assignments_read_as_a_shell_reads_them() {
        let v = parse_assignments(r#"A=1 B="two words" C='x "y"' D=a\ b E= F=k=v"#).unwrap();
        assert_eq!(
            v,
            vars(&[
                ("A", "1"),
                ("B", "two words"),
                ("C", "x \"y\""),
                ("D", "a b"),
                ("E", ""),
                ("F", "k=v"),
            ])
        );
        assert_eq!(parse_assignments("  ").unwrap(), Vars::new());
        assert!(parse_assignments("A").is_err());
        assert!(parse_assignments("1A=x").is_err());
        assert!(parse_assignments("A-B=x").is_err());
        assert!(parse_assignments("AGENT_MUX_MCP=x").is_err());
        assert!(parse_assignments("A=\"open").is_err());
    }

    #[test]
    fn a_profile_table_wins_over_the_global_one() {
        let saved = SavedEnv {
            all: vars(&[("A", "all"), ("B", "all")]),
            profiles: [("Codex".to_string(), vars(&[("B", "codex")]))].into(),
        };
        assert_eq!(
            saved.for_profile("Codex"),
            vars(&[("A", "all"), ("B", "codex")])
        );
        assert_eq!(
            saved.for_profile("Claude Code"),
            vars(&[("A", "all"), ("B", "all")])
        );
    }

    #[test]
    fn writing_changes_only_its_table_and_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.toml");
        let original = "\
# my settings
[tracing]
# keep this comment

[env]
# a note about A
A = \"1\"
B = \"old\"

[agents]
show_swarm = true
";
        std::fs::write(&path, original).unwrap();
        let back = write(
            &path,
            &Scope::All,
            &vars(&[("B", "new value"), ("C", "q\"uote")]),
            &["A".to_string()],
        )
        .unwrap();
        assert_eq!(back.all, vars(&[("B", "new value"), ("C", "q\"uote")]));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "\
# my settings
[tracing]
# keep this comment

[env]
# a note about A
B = \"new value\"
C = \"q\\\"uote\"

[agents]
show_swarm = true
"
        );
        // a profile's table is added at the end, its name quoted
        let back = write(
            &path,
            &Scope::Profile("Claude Code".into()),
            &vars(&[("D", "4")]),
            &[],
        )
        .unwrap();
        assert_eq!(
            back.for_profile("Claude Code").get("D").map(String::as_str),
            Some("4")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("show_swarm = true\n\n[profile_env.\"Claude Code\"]\nD = \"4\"\n"));
        // and found again by that header
        write(
            &path,
            &Scope::Profile("Claude Code".into()),
            &vars(&[("E", "5")]),
            &[],
        )
        .unwrap();
        let back = SavedEnv::read(&path).unwrap();
        assert_eq!(back.for_profile("Claude Code").len(), 4);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("[profile_env").count(), 1);
    }

    #[test]
    fn a_new_file_is_created_for_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("profiles.toml");
        write(&path, &Scope::All, &vars(&[("A", "1")]), &[]).unwrap();
        let cfg = crate::config::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(cfg.env, vars(&[("A", "1")]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // removing what is not there writes nothing
        let before = std::fs::read_to_string(&path).unwrap();
        write(&path, &Scope::All, &Vars::new(), &["Z".to_string()]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_layout_the_edit_cannot_follow_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.toml");
        let original = "env = { A = \"1\" }\n[tracing]\n";
        std::fs::write(&path, original).unwrap();
        let err = write(&path, &Scope::All, &vars(&[("B", "2")]), &[]).unwrap_err();
        assert!(err.to_string().contains("by hand"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn a_profile_is_named_by_its_name_or_its_harness() {
        let profiles = Config::default_profiles();
        assert_eq!(resolve_profile(&profiles, "codex").unwrap(), "Codex");
        assert_eq!(resolve_profile(&profiles, "claude").unwrap(), "Claude Code");
        assert_eq!(
            resolve_profile(&profiles, "claude code").unwrap(),
            "Claude Code"
        );
        assert!(resolve_profile(&profiles, "nope").is_err());
    }
}
