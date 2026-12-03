//! A container per target in the QA of a milestone (spec §42.14): the
//! port of spec-wave's Docker backend (`lib/qa-lead-backend.mjs`,
//! `qa.lead.container` of `.spec-wave.json`).
//!
//! By default a target of `qa-trail run` is `agent-mux project qa <n>` in
//! a worktree on this machine. With `--container` it runs in a container
//! of its own instead: one `docker run --rm` and one network per target,
//! the hub's checkout mounted read-only at `/repo` and cloned inside, so
//! two targets never share a working tree or a network. What comes back
//! is what always came back: the 🧪 report the run leaves on the issue.
//!
//! **The image is the team's.** It must hold what the command inside
//! needs: by default `agent-mux project qa`, so agent-mux itself (a Linux
//! build), a harness and `gh`. `agent-mux project qa-trail image` builds
//! one that does ([`dockerfile`]), from a checkout of agent-mux; a team
//! with an environment of its own builds its image `FROM` it. The
//! sessions inside write a trace store of their own, copied to this
//! machine when the target ends ([`traced`]).
//!
//! Probed with `docker run --help` (29.7.2) on 2026-11-28: `--rm`,
//! `--name`, `--network`, `-v`, `-w`, `-e NAME` (the value is taken from
//! the client's environment, so a credential is never on a command line).

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The command a target runs inside its container; the issue and
/// `--only` follow it.
pub const DEFAULT_COMMAND: &str = "agent-mux project qa";

/// The prefix of every container and network a cycle makes.
pub const PREFIX: &str = "agent-mux-qa";

/// `qa.lead.container` and `qa.setup` of the file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spec {
    pub image: Option<String>,
    /// Variables for the container: a value, or empty to take the host's.
    pub env: Vec<(String, String)>,
    /// `qa.setup`: run inside, before the target.
    pub setup: Option<String>,
}

/// spec-wave's `resolveLeadConfig`, for the container's keys.
pub fn spec(raw: &Value) -> Spec {
    let container = raw.pointer("/qa/lead/container");
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Spec {
        image: text(container.and_then(|c| c.get("image"))),
        env: container
            .and_then(|c| c.get("env"))
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        setup: text(raw.pointer("/qa/setup")),
    }
}

/// The variables a container gets (spec-wave's `resolveContainerEnv`):
/// the token for `gh` under both of its names, then each declared one
/// with its value, or the host's when it declares none. One with no
/// value anywhere is left out; `missing` names those.
pub fn environment(
    spec: &Spec,
    token: &str,
    host: impl Fn(&str) -> Option<String>,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut out: Vec<(String, String)> = Vec::new();
    if !token.trim().is_empty() {
        out.push(("GITHUB_TOKEN".into(), token.trim().to_string()));
        out.push(("GH_TOKEN".into(), token.trim().to_string()));
    }
    let mut missing = Vec::new();
    for (key, value) in &spec.env {
        let resolved = if value.is_empty() {
            host(key).unwrap_or_default()
        } else {
            value.clone()
        };
        if resolved.is_empty() {
            missing.push(key.clone());
            continue;
        }
        out.retain(|(k, _)| k != key);
        out.push((key.clone(), resolved));
    }
    (out, missing)
}

/// A word for `bash`: in single quotes, whatever it holds.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The script a container runs (spec-wave's `containerScript`): a clone
/// of its own from the read-only mount, the real remote put back so a
/// push reaches GitHub, the team's setup, then the target.
pub fn script(
    issue: u64,
    only: Option<&[u32]>,
    setup: Option<&str>,
    origin_url: Option<&str>,
    command: &str,
) -> String {
    let mut lines = vec![
        "set -euo pipefail".to_string(),
        "git clone /repo /spec-wave-work".to_string(),
        "cd /spec-wave-work".to_string(),
        "git config user.name \"spec-wave-qa\"".to_string(),
        "git config user.email \"spec-wave-qa[bot]@users.noreply.github.com\"".to_string(),
    ];
    if let Some(url) = origin_url.map(str::trim).filter(|u| !u.is_empty()) {
        lines.push(format!("git remote set-url origin {}", quoted(url)));
    }
    if let Some(s) = setup.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(s.to_string());
    }
    let only = match only {
        Some(list) if !list.is_empty() => format!(
            " --only {}",
            list.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => String::new(),
    };
    lines.push(format!("{} {issue}{only}", command.trim()));
    lines.join("\n")
}

/// Where a container keeps its trace store while it runs, and where the
/// host's folder for it is mounted.
const TRACES_INSIDE: &str = "/tmp/agent-mux-traces";
const TRACES_MOUNT: &str = "/agent-mux-traces";

/// A script whose sessions leave their traces on this machine (spec
/// §43.11). The store is kept on the container's own disk while it runs
/// (SQLite's write-ahead log does not work on every bind mount) and
/// copied to the mounted folder when the script ends, however it ends.
pub fn traced(script: &str) -> String {
    format!(
        "mkdir -p {TRACES_INSIDE}\nexport AGENT_MUX_TRACE_DB={TRACES_INSIDE}/traces.db\ntrap 'cp -f {TRACES_INSIDE}/traces.db* {TRACES_MOUNT}/ 2>/dev/null || true' EXIT\n{script}"
    )
}

/// The harnesses the image can hold: the name, its npm package and the
/// program it installs (asked of the registry with `npm view <package>
/// bin` on 2026-12-03). The others are installed some other way: one of
/// those goes in an image built `FROM` this one.
pub const IMAGE_HARNESSES: [(&str, &str, &str); 3] = [
    ("claude", "@anthropic-ai/claude-code", "claude"),
    ("codex", "@openai/codex", "codex"),
    ("pi", "@mariozechner/pi-coding-agent", "pi"),
];

/// The harnesses of `--harness a,b` (spec §44.5), in the order given
/// and once each; Claude Code when none is named, none with
/// `--no-harness`.
pub fn image_harnesses(raw: Option<&str>, none: bool) -> Result<Vec<&'static str>, String> {
    if none {
        return Ok(Vec::new());
    }
    let Some(raw) = raw else {
        return Ok(vec!["claude"]);
    };
    let mut out: Vec<&'static str> = Vec::new();
    for word in raw.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        let name = if word == "claude-code" {
            "claude"
        } else {
            word
        };
        match IMAGE_HARNESSES.iter().find(|(n, _, _)| *n == name) {
            Some((n, _, _)) if !out.contains(n) => out.push(n),
            Some(_) => {}
            None => {
                return Err(format!(
                    "the image cannot install {word:?}: it knows {} (another harness goes in an image built FROM this one)",
                    IMAGE_HARNESSES.map(|(n, _, _)| n).join(", ")
                ));
            }
        }
    }
    Ok(out)
}

/// The Dockerfile of an image that holds what the default command needs
/// (spec §43.11): a Linux build of agent-mux from a checkout of it,
/// `git`, `gh` and the harnesses named. Written and built by
/// `agent-mux project qa-trail image`.
pub fn dockerfile(harnesses: &[&str]) -> String {
    let packages: Vec<&str> = IMAGE_HARNESSES
        .iter()
        .filter(|(n, _, _)| harnesses.contains(n))
        .map(|(_, package, _)| *package)
        .collect();
    let programs: Vec<String> = IMAGE_HARNESSES
        .iter()
        .filter(|(n, _, _)| harnesses.contains(n))
        .map(|(_, _, program)| format!("{program} --version"))
        .collect();
    include_str!("qa_image.Dockerfile").replace(
        "{{HARNESS}}",
        &if packages.is_empty() {
            "# no harness: add yours in an image built FROM this one".to_string()
        } else {
            format!(
                "RUN npm install -g {} \\\n && {}",
                packages.join(" "),
                programs.join(" && ")
            )
        },
    )
}

/// What the build leaves out of its context: the build folders are
/// gigabytes, and none of this is needed to compile.
pub const DOCKERIGNORE: &str = "target\n.git\n.loop-worktrees\nlaunch-kit\nnode_modules\n";

/// The default tag of the image.
pub const IMAGE_TAG: &str = "agent-mux-qa:local";

/// Whether a folder is a checkout of agent-mux: the build's context.
pub fn is_source(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("Cargo.toml"))
        .is_ok_and(|t| t.lines().any(|l| l.trim() == "name = \"agent-mux\""))
}

/// Writes the Dockerfile and its ignore file in `dir` and answers the
/// arguments of `docker build`. BuildKit reads `<Dockerfile>.dockerignore`
/// beside the Dockerfile, so the checkout gets no file.
pub fn image_build(
    dir: &Path,
    source: &Path,
    tag: &str,
    harnesses: &[&str],
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join("Dockerfile");
    std::fs::write(&file, dockerfile(harnesses)).map_err(|e| format!("{}: {e}", file.display()))?;
    let ignore = dir.join("Dockerfile.dockerignore");
    std::fs::write(&ignore, DOCKERIGNORE).map_err(|e| format!("{}: {e}", ignore.display()))?;
    Ok(vec![
        "build".into(),
        "-t".into(),
        tag.to_string(),
        "-f".into(),
        file.to_string_lossy().into_owned(),
        source.to_string_lossy().into_owned(),
    ])
}

/// The arguments of `docker run` for one target. A variable is passed by
/// name only: its value travels in the client's environment. `traces` is
/// a folder of this machine the script's trace store is copied to.
pub fn run_args(
    id: &str,
    network: &str,
    checkout: &Path,
    traces: Option<&Path>,
    env: &[(String, String)],
    image: &str,
    script: &str,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "--name",
        id,
        "--network",
        network,
        "-v",
        &format!("{}:/repo:ro", checkout.display()),
        "-w",
        "/",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(dir) = traces {
        args.push("-v".into());
        args.push(format!("{}:{TRACES_MOUNT}", dir.display()));
    }
    for (key, _) in env {
        args.push("-e".into());
        args.push(key.clone());
    }
    args.extend([
        image.to_string(),
        "bash".into(),
        "-lc".into(),
        script.to_string(),
    ]);
    args
}

/// The `docker` to run: `$AGENT_MUX_DOCKER` names a stand-in for tests.
pub fn docker() -> String {
    std::env::var("AGENT_MUX_DOCKER")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| "docker".to_string())
}

fn quiet(args: &[&str]) -> Result<String, String> {
    let out = Command::new(docker())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", docker()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .lines()
            .next()
            .unwrap_or("it failed")
            .trim()
            .to_string())
    }
}

/// Does the daemon answer? Its version when it does.
pub fn available() -> Result<String, String> {
    quiet(&["info", "--format", "{{.ServerVersion}}"])
}

/// Is the image here, or can it be pulled?
pub fn image_available(image: &str) -> Result<&'static str, String> {
    if quiet(&["image", "inspect", image]).is_ok() {
        return Ok("the image is here");
    }
    quiet(&["pull", image]).map(|_| "the image was pulled")
}

/// Networks a cycle that was interrupted left behind: removed when
/// nothing uses them (docker refuses one that is in use).
pub fn sweep_networks() {
    let Ok(list) = quiet(&[
        "network",
        "ls",
        "--filter",
        &format!("name={PREFIX}-"),
        "--format",
        "{{.Name}}",
    ]) else {
        return;
    };
    for name in list.lines().map(str::trim).filter(|n| !n.is_empty()) {
        let _ = quiet(&["network", "rm", name]);
    }
}

/// How a container ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub ok: bool,
    pub timed_out: bool,
}

/// What one target's container runs, and with what.
#[derive(Debug, Clone, Copy)]
pub struct Job<'a> {
    /// The hub's checkout, mounted read-only.
    pub checkout: &'a Path,
    /// A folder of this machine for the sessions' trace store.
    pub traces: Option<&'a Path>,
    pub env: &'a [(String, String)],
    pub image: &'a str,
    pub script: &'a str,
}

/// Runs one target in a container of its own, with a network of its own,
/// until it ends or `timeout` passes; its output goes to `log`. The
/// network is removed afterwards. A container past its time is removed
/// by name, which also ends the client.
pub fn run(name: &str, job: &Job, timeout: Duration, log: &Path) -> Result<Ended, String> {
    let id = format!("{PREFIX}-{name}-{}", std::process::id());
    let network = format!("{id}-net");
    quiet(&["network", "create", &network])
        .map_err(|e| format!("the network was not created: {e}"))?;
    let outcome = (|| -> Result<Ended, String> {
        let out = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let mut child = Command::new(docker())
            .args(run_args(
                &id,
                &network,
                job.checkout,
                job.traces,
                job.env,
                job.image,
                job.script,
            ))
            .envs(job.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("{}: {e}", docker()))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Ok(Ended {
                        ok: status.success(),
                        timed_out: false,
                    });
                }
                Err(e) => return Err(e.to_string()),
                Ok(None) if started.elapsed() > timeout => {
                    let _ = quiet(&["rm", "-f", &id]);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(Ended {
                        ok: false,
                        timed_out: true,
                    });
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    })();
    let _ = quiet(&["network", "rm", &network]);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_files_container_keys_are_read_as_spec_wave_reads_them() {
        let raw = json!({"qa": {"setup": "  make up  ", "lead": {"container": {
            "image": " ghcr.io/acme/qa:1.4 ",
            "env": {"ANTHROPIC_API_KEY": "", "APP_URL": "http://app:3000", "N": 7}
        }}}});
        let s = spec(&raw);
        assert_eq!(s.image.as_deref(), Some("ghcr.io/acme/qa:1.4"));
        assert_eq!(s.setup.as_deref(), Some("make up"));
        assert_eq!(s.env.len(), 3);
        assert_eq!(spec(&json!({})), Spec::default());
        assert_eq!(
            spec(&json!({"qa": {"lead": {"container": {"image": "  "}}}})).image,
            None
        );

        // a declared variable with no value takes the host's; one with
        // none anywhere is named, and the token goes under both names
        let (env, missing) = environment(&s, " tok ", |k| {
            (k == "ANTHROPIC_API_KEY").then(|| "sk-host".to_string())
        });
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("GITHUB_TOKEN"), Some("tok"));
        assert_eq!(get("GH_TOKEN"), Some("tok"));
        assert_eq!(get("ANTHROPIC_API_KEY"), Some("sk-host"));
        assert_eq!(get("APP_URL"), Some("http://app:3000"));
        assert_eq!(missing, ["N"]);
        let (_, missing) = environment(&s, "tok", |_| None);
        assert_eq!(missing, ["ANTHROPIC_API_KEY", "N"]);
    }

    #[test]
    fn the_script_clones_sets_the_remote_runs_the_setup_then_the_target() {
        assert_eq!(
            script(
                318,
                Some(&[2, 5]),
                Some("make up"),
                Some("https://github.com/acme/it's.git"),
                DEFAULT_COMMAND
            ),
            "set -euo pipefail\ngit clone /repo /spec-wave-work\ncd /spec-wave-work\ngit config user.name \"spec-wave-qa\"\ngit config user.email \"spec-wave-qa[bot]@users.noreply.github.com\"\ngit remote set-url origin 'https://github.com/acme/it'\\''s.git'\nmake up\nagent-mux project qa 318 --only 2,5"
        );
        let plain = script(7, None, None, None, " npx qa ");
        assert!(plain.ends_with("\nnpx qa 7"), "{plain}");
        assert!(!plain.contains("set-url"));
    }

    #[test]
    fn a_credential_is_passed_by_name_never_by_value() {
        let env = vec![
            ("GH_TOKEN".to_string(), "secret-token".to_string()),
            ("APP_URL".to_string(), "http://app".to_string()),
        ];
        let args = run_args(
            "agent-mux-qa-318-1",
            "agent-mux-qa-318-1-net",
            Path::new("/work/hub"),
            None,
            &env,
            "ghcr.io/acme/qa:1.4",
            "echo hi",
        );
        assert_eq!(
            args,
            [
                "run",
                "--rm",
                "--name",
                "agent-mux-qa-318-1",
                "--network",
                "agent-mux-qa-318-1-net",
                "-v",
                "/work/hub:/repo:ro",
                "-w",
                "/",
                "-e",
                "GH_TOKEN",
                "-e",
                "APP_URL",
                "ghcr.io/acme/qa:1.4",
                "bash",
                "-lc",
                "echo hi"
            ]
        );
        assert!(!args.iter().any(|a| a.contains("secret-token")));
        // with a folder for the traces: one more mount, before the variables
        let traced_args = run_args(
            "id",
            "net",
            Path::new("/work/hub"),
            Some(Path::new("/host/traces")),
            &env,
            "image",
            "true",
        );
        assert_eq!(
            traced_args[10..12],
            ["-v", "/host/traces:/agent-mux-traces"]
        );
    }

    #[test]
    fn a_traced_script_keeps_its_store_inside_and_copies_it_out_at_the_end() {
        let s = traced("set -euo pipefail\nagent-mux project qa 7");
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(
            lines[1],
            "export AGENT_MUX_TRACE_DB=/tmp/agent-mux-traces/traces.db"
        );
        assert!(
            lines[2].starts_with("trap 'cp -f /tmp/agent-mux-traces/traces.db* /agent-mux-traces/")
        );
        assert!(lines[2].ends_with("EXIT"));
        assert_eq!(lines[3], "set -euo pipefail");
    }

    #[test]
    fn the_image_is_built_from_a_checkout_of_agent_mux_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src");
        std::fs::create_dir_all(&source).unwrap();
        assert!(!is_source(&source));
        std::fs::write(
            source.join("Cargo.toml"),
            "[package]\nname = \"agent-mux\"\n",
        )
        .unwrap();
        assert!(is_source(&source));
        let out = dir.path().join("image");
        let args = image_build(&out, &source, IMAGE_TAG, &["claude"]).unwrap();
        assert_eq!(args[..3], ["build", "-t", "agent-mux-qa:local"]);
        assert_eq!(args[5], source.to_string_lossy());
        let file = std::fs::read_to_string(out.join("Dockerfile")).unwrap();
        assert!(file.contains("cargo build --release --locked --bin agent-mux"));
        assert!(file.contains("install -y --no-install-recommends gh"));
        assert!(file.contains("npm install -g @anthropic-ai/claude-code"));
        assert!(!file.contains("{{"));
        assert!(
            std::fs::read_to_string(out.join("Dockerfile.dockerignore"))
                .unwrap()
                .starts_with("target\n")
        );
        // nothing was written in the checkout
        assert_eq!(std::fs::read_dir(&source).unwrap().count(), 1);
        assert!(!dockerfile(&[]).contains("claude-code"));
        // several harnesses are one layer, each checked to start
        let two = dockerfile(&image_harnesses(Some("codex, claude,codex"), false).unwrap());
        assert!(two.contains(
            "RUN npm install -g @anthropic-ai/claude-code @openai/codex \\\n && claude --version && codex --version\n"
        ), "{two}");
        assert_eq!(image_harnesses(None, false).unwrap(), vec!["claude"]);
        assert!(image_harnesses(Some("pi"), true).unwrap().is_empty());
        assert!(
            image_harnesses(Some("grok"), false)
                .unwrap_err()
                .contains("claude, codex, pi")
        );
    }
}
