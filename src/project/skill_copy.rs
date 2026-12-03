//! spec-wave's own skill, as its `update` refreshes it (spec §44.2): the
//! port of `commands/install-skill.mjs` and `lib/plugin-skills.mjs`
//! (spec-wave 1.7.6, read on 2026-12-03).
//!
//! A repository configured with spec-wave carries a copy of spec-wave's
//! skill for each coding agent it uses (`.claude/skills/spec-wave/`,
//! `.agents/skills/`, a block in `AGENTS.md`, …). The copy is static and
//! stamped with the CLI's version, so it goes out of date with every
//! release. This module says which copies differ from the one compiled in
//! here and writes them. The texts are spec-wave's, byte for byte: its
//! `update` compares a copy with what it would write.
//!
//! This is not agent-mux's skill system (`src/skill/`): nothing here is
//! installed for a session agent-mux starts.

use super::init::CLI_VERSION;
use super::spec_wave_plugin::PLUGIN_SKILL_FILES;
use std::path::{Path, PathBuf};

/// spec-wave's `templates/skill/SKILL.md`.
pub const SKILL_SOURCE: &str = include_str!("spec_wave_templates/skill/SKILL.md");

pub const BLOCK_START: &str = "<!-- spec-wave:start -->";
pub const BLOCK_END: &str = "<!-- spec-wave:end -->";

const PKG: &str = "@spec-wave/cli";

/// The shape a copy is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The native `SKILL.md` (Claude Code, opencode).
    Skill,
    /// One folder per plugin skill (Codex).
    SkillsDir,
    /// A Cursor rule.
    Mdc,
    /// A plain rules file.
    Rules,
    /// A block between markers in a shared file.
    Agents,
}

/// A coding agent spec-wave installs its skill for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub key: &'static str,
    pub name: &'static str,
    pub format: Format,
    /// The agent is in use when one of these is in the folder.
    pub detect: &'static [&'static str],
    pub project: &'static str,
    pub global: Option<&'static str>,
    pub global_format: Option<Format>,
}

/// spec-wave's `TARGETS`, in its order.
pub const TARGETS: [Target; 8] = [
    Target {
        key: "claude",
        name: "Claude Code",
        format: Format::Skill,
        detect: &[".claude"],
        project: ".claude/skills/spec-wave/SKILL.md",
        global: Some(".claude/skills/spec-wave/SKILL.md"),
        global_format: None,
    },
    Target {
        key: "codex",
        name: "Codex CLI",
        format: Format::SkillsDir,
        detect: &[".codex", ".agents"],
        project: ".agents/skills",
        global: Some(".agents/skills"),
        global_format: None,
    },
    Target {
        key: "opencode",
        name: "opencode",
        format: Format::Skill,
        detect: &[".opencode"],
        project: ".opencode/skills/spec-wave/SKILL.md",
        global: Some(".config/opencode/skills/spec-wave/SKILL.md"),
        global_format: None,
    },
    Target {
        key: "cursor",
        name: "Cursor",
        format: Format::Mdc,
        detect: &[".cursor"],
        project: ".cursor/rules/spec-wave.mdc",
        global: None,
        global_format: None,
    },
    Target {
        key: "cline",
        name: "Cline",
        format: Format::Rules,
        detect: &[".clinerules"],
        project: ".clinerules/spec-wave.md",
        global: None,
        global_format: None,
    },
    Target {
        key: "kilo",
        name: "Kilo Code",
        format: Format::Rules,
        detect: &[".kilocode"],
        project: ".kilocode/rules/spec-wave.md",
        global: Some(".kilocode/rules/spec-wave.md"),
        global_format: None,
    },
    Target {
        key: "antigravity",
        name: "Antigravity",
        format: Format::Rules,
        detect: &[".agent", "GEMINI.md"],
        project: ".agent/rules/spec-wave.md",
        global: Some(".gemini/AGENTS.md"),
        global_format: Some(Format::Agents),
    },
    Target {
        key: "agents",
        name: "AGENTS.md (genérico)",
        format: Format::Agents,
        detect: &["AGENTS.md"],
        project: "AGENTS.md",
        global: Some(".config/opencode/AGENTS.md"),
        global_format: None,
    },
];

/// A skill file split as spec-wave's `parseSkill` splits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// `description` of the frontmatter, when it is YAML that has one.
    pub description: Option<String>,
    pub frontmatter: String,
    pub body: String,
}

/// `^---\n([\s\S]*?)\n---\n?([\s\S]*)$`: the frontmatter and what follows.
fn split_frontmatter(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let after = &rest[end + 4..];
    Some((&rest[..end], after.strip_prefix('\n').unwrap_or(after)))
}

pub fn parse_skill(raw: &str) -> Parsed {
    let Some((frontmatter, body)) = split_frontmatter(raw) else {
        return Parsed {
            description: None,
            frontmatter: String::new(),
            body: raw.trim().to_string(),
        };
    };
    let description = serde_yaml::from_str::<serde_yaml::Value>(frontmatter)
        .ok()
        .and_then(|v| {
            v.get("description")
                .and_then(|d| d.as_str())
                .map(str::to_string)
        });
    Parsed {
        description,
        frontmatter: frontmatter.to_string(),
        body: body.trim().to_string(),
    }
}

/// The line at the top of an installed copy. It keeps `@latest`: the
/// whole copy is pinned afterwards.
pub fn version_banner(version: &str) -> String {
    format!(
        "> ⚙️ **spec-wave skill v{version}** — esta skill é uma cópia estática. Se `npx @spec-wave/cli@latest --version` indicar uma versão maior, ela está desatualizada: rode `npx @spec-wave/cli@latest update` (atualiza só o que mudou) ou `npx @spec-wave/cli@latest install-skill --force` (só a skill)."
    )
}

/// `1.0.7` → `1`.
fn major_of(version: &str) -> Option<&str> {
    let v = version.trim_start();
    let v = v.strip_prefix('v').unwrap_or(v);
    let digits = v.find(|c: char| !c.is_ascii_digit())?;
    (digits > 0 && v[digits..].starts_with('.')).then(|| &v[..digits])
}

/// `@spec-wave/cli@latest` becomes the major of the version that
/// installs: an agent that follows the copy stays on its release line.
pub fn pin_cli_refs(text: &str, version: &str) -> String {
    match major_of(version) {
        Some(major) => text.replace(&format!("{PKG}@latest"), &format!("{PKG}@{major}")),
        None => text.to_string(),
    }
}

/// The copy of the skill in one format.
pub fn render_content(format: Format, parsed: &Parsed, version: &str) -> String {
    let description = parsed.description.as_deref().unwrap_or("Skill spec-wave.");
    let banner = version_banner(version);
    let body = &parsed.body;
    let raw = match format {
        Format::Skill => format!("---\n{}\n---\n\n{banner}\n\n{body}\n", parsed.frontmatter),
        Format::Mdc => format!(
            "---\ndescription: {}\nalwaysApply: false\n---\n\n{banner}\n\n{body}\n",
            serde_json::to_string(description).unwrap_or_default()
        ),
        Format::Rules => format!("# spec-wave\n\n{banner}\n\n{description}\n\n{body}\n"),
        Format::Agents => format!(
            "{BLOCK_START}\n\n# spec-wave\n\n{banner}\n\n{description}\n\n{body}\n\n{BLOCK_END}\n"
        ),
        Format::SkillsDir => body.clone(),
    };
    pin_cli_refs(&raw, version)
}

/// Where the block is in a shared file: from its start marker to the end
/// of its end marker.
fn block_span(content: &str) -> Option<(usize, usize)> {
    let start = content.find(BLOCK_START)?;
    let end = content[start + BLOCK_START.len()..].find(BLOCK_END)?;
    Some((start, start + BLOCK_START.len() + end + BLOCK_END.len()))
}

/// The block of a shared file, markers included.
pub fn extract_agents_block(content: &str) -> Option<&str> {
    block_span(content).map(|(a, b)| &content[a..b])
}

/// Puts the block in a shared file's text, in place of the one that is
/// there or after everything else. The rest of the file is kept.
pub fn merge_agents_content(existing: &str, block: &str) -> String {
    if let Some((start, end)) = block_span(existing) {
        // the block ends in a newline of its own: the one after the old
        // marker goes with it
        let end = if existing[end..].starts_with('\n') {
            end + 1
        } else {
            end
        };
        return format!("{}{block}{}", &existing[..start], &existing[end..]);
    }
    if existing.trim().is_empty() {
        return block.to_string();
    }
    format!("{}\n\n{block}", existing.trim_end())
}

/// One file of a plugin skill as it is written: only `SKILL.md` gets the
/// banner, after its frontmatter; every file is pinned.
pub fn render_plugin_file(rel: &str, raw: &str, version: &str) -> String {
    let text = if rel != "SKILL.md" {
        raw.to_string()
    } else {
        match split_frontmatter(raw) {
            Some((front, body)) => format!(
                "---\n{front}\n---\n\n{}\n\n{}\n",
                version_banner(version),
                body.trim()
            ),
            None => format!("{}\n\n{}\n", version_banner(version), raw.trim()),
        }
    };
    pin_cli_refs(&text, version)
}

/// Every file of the plugin's skills under `dest`, rendered.
pub fn plugin_files(dest: &Path, version: &str) -> Vec<(PathBuf, String)> {
    PLUGIN_SKILL_FILES
        .iter()
        .map(|(skill, rel, raw)| {
            let mut path = dest.join(skill);
            for part in rel.split('/') {
                path.push(part);
            }
            (path, render_plugin_file(rel, raw, version))
        })
        .collect()
}

/// A copy that is not the one this version writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub target: Target,
    pub dest: PathBuf,
    pub format: Format,
    /// The text to write; `None` for a folder of skills, which is many.
    pub desired: Option<String>,
    /// `absent`, `block absent` or `out of date`.
    pub reason: &'static str,
}

fn dest_of(target: &Target, base: &Path, global: bool) -> Option<(PathBuf, Format)> {
    let rel = if global {
        target.global?
    } else {
        target.project
    };
    let format = match (global, target.global_format) {
        (true, Some(f)) => f,
        _ => target.format,
    };
    Some((base.join(rel), format))
}

/// Why a copy would be written again; `None` when it is up to date.
fn copy_reason(dest: &Path, format: Format, parsed: &Parsed) -> Option<&'static str> {
    if format == Format::SkillsDir {
        if !dest.exists() {
            return Some("absent");
        }
        let stale = plugin_files(dest, CLI_VERSION)
            .iter()
            .any(|(path, content)| std::fs::read_to_string(path).ok().as_ref() != Some(content));
        return stale.then_some("out of date");
    }
    let desired = render_content(format, parsed, CLI_VERSION);
    let Ok(existing) = std::fs::read_to_string(dest) else {
        return Some("absent");
    };
    if format == Format::Agents {
        return match extract_agents_block(&existing) {
            None => Some("block absent"),
            Some(block) if block.trim() != desired.trim() => Some("out of date"),
            Some(_) => None,
        };
    }
    (existing != desired).then_some("out of date")
}

/// The copies to write for the agents in use in `base` (a repository's
/// root, or the home folder with `global`). Only reads.
pub fn detect(base: &Path, global: bool) -> Vec<Job> {
    let parsed = parse_skill(SKILL_SOURCE);
    TARGETS
        .iter()
        .filter(|t| t.detect.iter().any(|sig| base.join(sig).exists()))
        .filter_map(|t| {
            let (dest, format) = dest_of(t, base, global)?;
            let reason = copy_reason(&dest, format, &parsed)?;
            Some(Job {
                target: *t,
                desired: (format != Format::SkillsDir)
                    .then(|| render_content(format, &parsed, CLI_VERSION)),
                dest,
                format,
                reason,
            })
        })
        .collect()
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes one copy. A shared file keeps everything but the block.
pub fn apply(job: &Job) -> Result<(), String> {
    if job.format == Format::SkillsDir {
        for (path, content) in plugin_files(&job.dest, CLI_VERSION) {
            write_file(&path, &content)?;
        }
        return Ok(());
    }
    let desired = job.desired.as_deref().unwrap_or_default();
    let content = if job.format == Format::Agents {
        merge_agents_content(
            &std::fs::read_to_string(&job.dest).unwrap_or_default(),
            desired,
        )
    } else {
        desired.to_string()
    };
    write_file(&job.dest, &content)
}

/// A file of a copy, by its path inside the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    pub rel: String,
    pub content: RepoContent,
}

/// What the file holds: the whole text, or a block to put in whatever
/// the base has (a shared file's local edits are nobody's to publish).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoContent {
    Whole(String),
    Block(String),
}

/// The files a job writes that are inside `root`: the key to ask the
/// base whether it versions that copy. A global copy has none.
pub fn repo_files(job: &Job, root: &Path) -> Vec<RepoFile> {
    let items: Vec<(PathBuf, RepoContent)> = if job.format == Format::SkillsDir {
        plugin_files(&job.dest, CLI_VERSION)
            .into_iter()
            .map(|(p, c)| (p, RepoContent::Whole(c)))
            .collect()
    } else {
        let desired = job.desired.clone().unwrap_or_default();
        vec![(
            job.dest.clone(),
            if job.format == Format::Agents {
                RepoContent::Block(desired)
            } else {
                RepoContent::Whole(desired)
            },
        )]
    };
    items
        .into_iter()
        .filter_map(|(abs, content)| {
            let rel = abs.strip_prefix(root).ok()?;
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            (!rel.is_empty()).then_some(RepoFile { rel, content })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_is_the_source_with_a_banner_and_pinned_to_the_major() {
        let parsed = parse_skill(SKILL_SOURCE);
        assert!(parsed.frontmatter.starts_with("name: spec-wave\n"));
        assert!(
            parsed
                .description
                .as_deref()
                .unwrap()
                .starts_with("Use when")
        );
        let copy = render_content(Format::Skill, &parsed, "1.7.6");
        assert!(copy.starts_with("---\nname: spec-wave\n"));
        assert!(copy.contains("\n---\n\n> ⚙️ **spec-wave skill v1.7.6** — "));
        // the source says @latest; the copy never does, permissions included
        assert!(SKILL_SOURCE.contains("Bash(npx @spec-wave/cli@latest *)"));
        assert!(!copy.contains("@spec-wave/cli@latest"));
        assert!(copy.contains("Bash(npx @spec-wave/cli@1 *)"));
        assert!(copy.ends_with('\n') && !copy.ends_with("\n\n"));
        assert_eq!(major_of("v0.35.2"), Some("0"));
        assert_eq!(major_of("x"), None);
        assert_eq!(
            pin_cli_refs("a @spec-wave/cli@latest", "?"),
            "a @spec-wave/cli@latest"
        );
    }

    #[test]
    fn the_other_formats() {
        let parsed = Parsed {
            description: Some("Faz \"isto\".".into()),
            frontmatter: "name: x".into(),
            body: "corpo".into(),
        };
        let b = version_banner("2.0.0").replace("@latest", "@2");
        assert_eq!(
            render_content(Format::Mdc, &parsed, "2.0.0"),
            format!(
                "---\ndescription: \"Faz \\\"isto\\\".\"\nalwaysApply: false\n---\n\n{b}\n\ncorpo\n"
            )
        );
        assert_eq!(
            render_content(Format::Rules, &parsed, "2.0.0"),
            format!("# spec-wave\n\n{b}\n\nFaz \"isto\".\n\ncorpo\n")
        );
        assert_eq!(
            render_content(Format::Agents, &parsed, "2.0.0"),
            format!(
                "{BLOCK_START}\n\n# spec-wave\n\n{b}\n\nFaz \"isto\".\n\ncorpo\n\n{BLOCK_END}\n"
            )
        );
        // no frontmatter: the whole text is the body
        let plain = parse_skill("  só texto \n");
        assert_eq!(
            (plain.frontmatter.as_str(), plain.body.as_str()),
            ("", "só texto")
        );
        assert_eq!(plain.description, None);
    }

    #[test]
    fn a_shared_file_keeps_everything_but_the_block() {
        let block = format!("{BLOCK_START}\nnovo\n{BLOCK_END}\n");
        assert_eq!(merge_agents_content("", &block), block);
        assert_eq!(merge_agents_content(" \n", &block), block);
        assert_eq!(
            merge_agents_content("# Meu\n\ntexto\n\n", &block),
            format!("# Meu\n\ntexto\n\n{block}")
        );
        let old = format!("antes\n\n{BLOCK_START}\nvelho\n{BLOCK_END}\ndepois\n");
        assert_eq!(
            merge_agents_content(&old, &block),
            format!("antes\n\n{block}depois\n")
        );
        assert_eq!(
            extract_agents_block(&old),
            Some(format!("{BLOCK_START}\nvelho\n{BLOCK_END}").as_str())
        );
        assert_eq!(extract_agents_block("nada"), None);
    }

    #[test]
    fn only_the_agents_in_use_get_a_copy_and_an_up_to_date_one_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(detect(root, false).is_empty());
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::create_dir_all(root.join(".agents")).unwrap();
        std::fs::write(root.join("AGENTS.md"), "# Projeto\n").unwrap();
        let jobs = detect(root, false);
        assert_eq!(
            jobs.iter()
                .map(|j| (j.target.key, j.reason))
                .collect::<Vec<_>>(),
            vec![
                ("claude", "absent"),
                ("codex", "absent"),
                ("agents", "block absent")
            ]
        );
        // inside the repository, by path
        let files = repo_files(&jobs[0], root);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel, ".claude/skills/spec-wave/SKILL.md");
        let codex = repo_files(&jobs[1], root);
        assert_eq!(codex.len(), PLUGIN_SKILL_FILES.len());
        assert_eq!(codex[0].rel, ".agents/skills/audit/SKILL.md");
        assert!(matches!(
            repo_files(&jobs[2], root)[0].content,
            RepoContent::Block(_)
        ));
        assert!(repo_files(&jobs[0], &root.join("elsewhere")).is_empty());

        for j in &jobs {
            apply(j).unwrap();
        }
        assert!(detect(root, false).is_empty());
        let agents = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
        assert!(agents.starts_with("# Projeto\n\n<!-- spec-wave:start -->"));
        // an edited copy is out of date; the shared file's own text is not
        std::fs::write(root.join("AGENTS.md"), format!("{agents}\nmais\n")).unwrap();
        std::fs::write(root.join(".agents/skills/audit/SKILL.md"), "x").unwrap();
        assert_eq!(
            detect(root, false)
                .iter()
                .map(|j| (j.target.key, j.reason))
                .collect::<Vec<_>>(),
            vec![("codex", "out of date")]
        );
        // a plugin skill's own file gets the banner after its frontmatter
        let rendered = render_plugin_file("SKILL.md", "---\nname: a\n---\ncorpo\n", "1.0.0");
        assert!(rendered.starts_with("---\nname: a\n---\n\n> ⚙️ **spec-wave skill v1.0.0**"));
        assert!(rendered.ends_with("\n\ncorpo\n"));
        assert_eq!(
            render_plugin_file("reference/a.md", "x @spec-wave/cli@latest\n", "1.0.0"),
            "x @spec-wave/cli@1\n"
        );
    }

    #[test]
    fn a_global_copy_goes_where_the_agent_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::write(home.join("GEMINI.md"), "").unwrap();
        std::fs::create_dir_all(home.join(".cursor")).unwrap();
        let jobs = detect(home, true);
        // Cursor has no global file; Antigravity's is a shared one
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].dest, home.join(".gemini/AGENTS.md"));
        assert_eq!(jobs[0].format, Format::Agents);
    }

    /// Compares every copy with what spec-wave's own code renders. Run
    /// by hand with `AGENT_MUX_SPEC_WAVE_RENDERED` naming a folder Node
    /// wrote (`skill.txt`, `mdc.txt`, `rules.txt`, `agents.txt`,
    /// `merged.txt` and `plugin/`); it was, on 2026-12-03 against 1.7.6.
    #[test]
    #[ignore]
    fn every_copy_is_byte_for_byte_what_spec_wave_writes() {
        let dir = PathBuf::from(std::env::var("AGENT_MUX_SPEC_WAVE_RENDERED").unwrap());
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let parsed = parse_skill(SKILL_SOURCE);
        for (format, file) in [
            (Format::Skill, "skill.txt"),
            (Format::Mdc, "mdc.txt"),
            (Format::Rules, "rules.txt"),
            (Format::Agents, "agents.txt"),
        ] {
            assert!(
                render_content(format, &parsed, CLI_VERSION) == read(file),
                "{file}"
            );
        }
        assert!(
            merge_agents_content(
                "# Projeto\n",
                &render_content(Format::Agents, &parsed, CLI_VERSION)
            ) == read("merged.txt")
        );
        let files = plugin_files(&dir.join("plugin"), CLI_VERSION);
        assert_eq!(files.len(), 32);
        for (path, content) in files {
            assert!(
                std::fs::read_to_string(&path).unwrap() == content,
                "{}",
                path.display()
            );
        }
    }
}
