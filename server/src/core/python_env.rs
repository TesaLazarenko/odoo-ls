//! The environment of the configured Python interpreter: its version, its
//! `EXTENSION_SUFFIXES` and the `sys.path` directories to index.
//!
//! The interpreter is run once per server start, with a single probe script.
//! When it runs in a Docker (or Podman) container (`python_command = "docker exec -i
//! <container> python3"`, `"docker compose exec -T <service> python3"`, see
//! `ContainerCommand`), the directories of its `sys.path` live in the container:
//! - the ones covered by `path_mappings` (volumes) are read at their host path;
//! - the others are copied once per image (`tar` in the container, `docker cp` when it
//!   fails) to the cache directory, without bytecode and with compiled extensions reduced
//!   to empty placeholders, and indexed there.
//!
//! The result is cached on disk, keyed by the command and the mappings, and tagged with
//! the image ID of the container. While the image does not change, a start only runs
//! `docker inspect`, never `docker exec`. When Docker or the container is unavailable, or
//! the container cannot be entered after its image changed, the last cached environment
//! is used.

use std::collections::HashSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rustc_hash::FxHasher;
use serde::{Deserialize, Serialize};

use crate::S;

/// Prints, as one JSON line, everything the server needs from the interpreter. With the
/// argument `entries` (container interpreters only), also the names in each `sys.path`
/// directory, which let a copy leave packages out. A directory that cannot be listed has
/// no entry list, and paths or names that are not UTF-8 are left out: JSON cannot carry them.
pub const PROBE_SCRIPT: &str = r#"import sys, os, json, importlib.machinery
def utf8(s):
    try:
        s.encode('utf-8')
        return True
    except UnicodeEncodeError:
        return False
def ls(d):
    try:
        return sorted(n for n in os.listdir(d) if utf8(n))
    except OSError:
        return None
p = [p for p in sys.path if p and utf8(p) and os.path.isdir(p)]
r = {'version_info': list(sys.version_info)[:3], 'platform': sys.platform, 'ext_suffixes': list(importlib.machinery.EXTENSION_SUFFIXES), 'sys_path': p}
if 'entries' in sys.argv[1:]:
    r['entries'] = {d: e for d in p for e in [ls(d)] if e is not None}
print(json.dumps(r))"#;

/// Bump when the cache layout or the copy filter changes: older caches are then ignored
/// (environments, and copies through `COPY_MARKER`).
const CACHE_FORMAT: u32 = 3;

/// Written into a copy before it is renamed into place. A directory without it (an
/// interrupted copy, a parent created for a nested entry, a copy of an older format) is
/// copied again.
const COPY_MARKER: &str = ".ols-copy-complete";

/// Top-level packages left out of the copies. The server reads Odoo from `odoo_path`,
/// which has to be on this machine; the `odoo` package of an official image's
/// `dist-packages` is most of its size (1.3 of 1.4 GB for Odoo 18).
const NOT_COPIED_PACKAGES: &[&str] = &["odoo"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PythonEnv {
    pub version: Vec<u64>,
    /// `sys.platform`. Environments cached before it was probed are those of containers.
    #[serde(default = "linux")]
    pub platform: String,
    pub ext_suffixes: Vec<String>,
    /// `sys.path` directories, as paths of this machine, in the interpreter's order.
    pub sys_path: Vec<String>,
}

#[derive(Debug)]
pub struct ResolvedPythonEnv {
    pub env: PythonEnv,
    /// The environment comes from the disk cache: the interpreter was not run.
    pub from_cache: bool,
    /// What the user should know: skipped `sys.path` entries, copies, fallbacks.
    pub notes: Vec<String>,
}

/// `container_path=host_path`, as given by `path_mappings`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PathMapping {
    pub container: String,
    pub host: String,
}

impl PathMapping {
    pub fn parse(entry: &str) -> Option<Self> {
        let (container, host) = entry.split_once('=')?;
        let container = container.trim().trim_end_matches('/');
        let host = host.trim();
        if container.is_empty() || host.is_empty() {
            return None;
        }
        Some(Self {
            container: container.to_string(),
            host: host.to_string(),
        })
    }
}

/// Splits a command line into words: whitespace separates them, single and double
/// quotes group them, a backslash escapes the next character outside single quotes.
pub fn split_command(command: &str) -> Vec<String> {
    let mut words = vec![];
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                in_word = true;
            }
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            (None, c) => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Maps a container path through the longest matching mapping.
pub fn map_path(path: &str, mappings: &[PathMapping]) -> Option<String> {
    mappings
        .iter()
        .filter_map(|m| {
            let rest = path.strip_prefix(m.container.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then_some((m, rest))
        })
        .max_by_key(|(m, _)| m.container.len())
        .map(|(m, rest)| {
            if rest.is_empty() {
                m.host.clone()
            } else {
                Path::new(&m.host)
                    .join(rest.trim_start_matches('/'))
                    .to_string_lossy()
                    .into_owned()
            }
        })
}

/// The container a command enters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContainerRef {
    /// `docker exec <container>`.
    Name(String),
    /// `docker compose [options] exec <service>`: the container of the service, found with
    /// `docker compose [options] ps -a -q <service>` (`--index`: the n-th one).
    Compose {
        options: Vec<String>,
        service: String,
        index: Option<usize>,
    },
    /// `podman exec -l`: the latest container (`podman ps -l -q`).
    Latest,
}

/// A command that runs the interpreter in a container: `docker exec`, `docker container exec`,
/// `docker compose exec`, the same for `podman`, with global options (`--context`, `-H`) and
/// a `sudo` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerCommand {
    /// The words that run the CLI: `sudo`, `docker` and the global options.
    pub cli: Vec<String>,
    pub target: ContainerRef,
}

/// Global options of `docker`/`podman` that take a value (the others are flags).
const CLI_OPTIONS_WITH_VALUE: &[&str] = &[
    "-c",
    "--context",
    "--connection",
    "-H",
    "--host",
    "--url",
    "--config",
    "-l",
    "--log-level",
    "--tlscacert",
    "--tlscert",
    "--tlskey",
    "--identity",
    "--root",
    "--runroot",
    "--storage-driver",
    "--cgroup-manager",
    "--tmpdir",
    "--events-backend",
    "--hooks-dir",
    "--imagestore",
    "--ssh",
    "--out",
    "--module",
    "--network-cmd-path",
];
/// Options of `docker compose` that take a value.
const COMPOSE_OPTIONS_WITH_VALUE: &[&str] = &[
    "-f",
    "--file",
    "-p",
    "--project-name",
    "--project-directory",
    "--env-file",
    "--profile",
    "--ansi",
    "--parallel",
    "--progress",
];

fn program_name(word: &str) -> Option<&str> {
    Path::new(word).file_stem()?.to_str()
}

/// Skips options from `i`: `with_value` options take the next word (unless written `--x=v`).
fn skip_options(command: &[String], mut i: usize, with_value: &[&str]) -> usize {
    while let Some(arg) = command.get(i).filter(|a| a.len() > 1 && a.starts_with('-')) {
        i += if !arg.contains('=') && with_value.contains(&arg.as_str()) {
            2
        } else {
            1
        };
    }
    i
}

/// Skips the options of `exec` from `i`; returns the index of the first other word and whether
/// `-l`/`--latest` (podman) was given.
fn skip_exec_options(command: &[String], mut i: usize, podman: bool) -> (usize, bool) {
    let mut latest = false;
    while let Some(arg) = command.get(i) {
        if let Some(long) = arg.strip_prefix("--") {
            let (name, has_value) = match long.split_once('=') {
                Some((name, _)) => (name, true),
                None => (long, false),
            };
            latest |= podman && name == "latest";
            let takes_value = matches!(
                name,
                "env" | "env-file" | "user" | "workdir" | "detach-keys" | "index" | "preserve-fds"
            );
            i += if takes_value && !has_value { 2 } else { 1 };
        } else if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            // Short flags may be grouped (`-it`, `-iu odoo`): a flag with a value takes the
            // rest of the word (`-uodoo`) or, when it ends the word, the next one.
            let value_flag = cluster.find(['e', 'u', 'w']);
            latest |= podman && value_flag.map_or(cluster, |v| &cluster[..v]).contains('l');
            i += if value_flag == Some(cluster.len() - 1) { 2 } else { 1 };
        } else {
            break;
        }
    }
    (i, latest)
}

impl ContainerCommand {
    pub fn parse(command: &[String]) -> Option<Self> {
        let mut i = 0;
        // `sudo [-E] [-u user] docker ...`
        if program_name(command.first()?) == Some("sudo") {
            i = skip_options(command, 1, &["-u", "--user", "-g", "--group", "-h", "--host"]);
        }
        let name = program_name(command.get(i)?)?;
        if !matches!(name, "docker" | "podman") {
            return None;
        }
        let podman = name == "podman";
        i = skip_options(command, i + 1, CLI_OPTIONS_WITH_VALUE);
        let cli = command[..i].to_vec();
        match command.get(i)?.as_str() {
            "exec" => Self::parse_exec(command, i + 1, cli, podman),
            "container" if command.get(i + 1).map(String::as_str) == Some("exec") => {
                Self::parse_exec(command, i + 2, cli, podman)
            }
            "compose" => {
                let start = i + 1;
                let at_exec = skip_options(command, start, COMPOSE_OPTIONS_WITH_VALUE);
                if command.get(at_exec).map(String::as_str) != Some("exec") {
                    return None;
                }
                let options = command[start..at_exec].to_vec();
                let index = command[at_exec..]
                    .windows(2)
                    .find_map(|w| if w[0] == "--index" { w[1].parse().ok() } else { None })
                    .or_else(|| {
                        command[at_exec..]
                            .iter()
                            .find_map(|w| w.strip_prefix("--index=")?.parse().ok())
                    });
                let (service_at, _) = skip_exec_options(command, at_exec + 1, false);
                let service = command.get(service_at)?;
                (command.len() > service_at + 1).then(|| Self {
                    cli,
                    target: ContainerRef::Compose {
                        options,
                        service: service.clone(),
                        index,
                    },
                })
            }
            _ => None,
        }
    }

    fn parse_exec(command: &[String], start: usize, cli: Vec<String>, podman: bool) -> Option<Self> {
        let (i, latest) = skip_exec_options(command, start, podman);
        if latest {
            // `podman exec -l python3`: no container word, the interpreter follows.
            return (command.len() > i).then_some(Self {
                cli,
                target: ContainerRef::Latest,
            });
        }
        let container = command.get(i)?;
        // The container, followed by the interpreter.
        (command.len() > i + 1).then(|| Self {
            cli,
            target: ContainerRef::Name(container.clone()),
        })
    }

    /// The container the command enters. Runs `ps` for a compose service or `-l`, never
    /// enters a container; a stopped container is found too.
    pub fn resolve(&self) -> Result<DockerExec, String> {
        let lookup = |args: Vec<String>, what: &str, nth: usize| -> Result<String, String> {
            let output = cli_command(&self.cli)
                .args(&args)
                .stdin(Stdio::null())
                .output_within(DOCKER_TIMEOUT)
                .map_err(|e| format!("cannot run {}: {e}", self.cli.join(" ")))?;
            let found = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .nth(nth)
                .map(str::to_string);
            match found {
                Some(container) if output.status.success() => Ok(container),
                _ => Err(format!(
                    "cannot find the container of {what}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )),
            }
        };
        let container = match &self.target {
            ContainerRef::Name(name) => name.clone(),
            ContainerRef::Compose {
                options,
                service,
                index,
            } => {
                let mut args = vec![S!("compose")];
                args.extend(options.iter().cloned());
                args.extend([S!("ps"), S!("-a"), S!("-q"), service.clone()]);
                lookup(
                    args,
                    &format!("service '{service}'"),
                    index.unwrap_or(1).saturating_sub(1),
                )?
            }
            ContainerRef::Latest => lookup(vec![S!("ps"), S!("-l"), S!("-q")], "the latest container", 0)?,
        };
        Ok(DockerExec {
            cli: self.cli.clone(),
            container,
        })
    }
}

/// A container and the words that run its CLI (`docker`, `sudo docker --context dev`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerExec {
    pub cli: Vec<String>,
    pub container: String,
}

fn cli_command(cli: &[String]) -> Command {
    let mut command = Command::new(&cli[0]);
    command.args(&cli[1..]);
    command
}

/// How long a call of the Docker CLI (`ps`, `inspect`, `ls`) may take: a daemon that does not
/// answer must not keep the server from starting.
const DOCKER_TIMEOUT: Duration = Duration::from_secs(60);
/// `docker diff`, the probe (which lists the `sys.path` directories), the listing of a volume.
const LONG_TIMEOUT: Duration = Duration::from_secs(180);
/// A copy is stopped when the archive streams nothing for this long.
const COPY_INACTIVITY: Duration = Duration::from_secs(300);

thread_local! {
    /// Shorter timeouts for the tests of this thread.
    static TIMEOUT_OVERRIDE: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn limit(timeout: Duration) -> Duration {
    TIMEOUT_OVERRIDE.with(|t| t.get()).unwrap_or(timeout)
}

trait OutputWithin {
    /// `Command::output`, the process killed after `timeout` (an error `TimedOut` then).
    fn output_within(&mut self, timeout: Duration) -> std::io::Result<std::process::Output>;
}

impl OutputWithin for Command {
    fn output_within(&mut self, timeout: Duration) -> std::io::Result<std::process::Output> {
        let timeout = limit(timeout);
        let mut child = self.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let out = std::thread::spawn(move || {
            let mut v = vec![];
            let _ = stdout.read_to_end(&mut v);
            v
        });
        let err = std::thread::spawn(move || {
            let mut v = vec![];
            let _ = stderr.read_to_end(&mut v);
            v
        });
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                // the readers end when the pipes close: not waited for
                drop((out, err));
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("no answer in {} s", timeout.as_secs()),
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        Ok(std::process::Output {
            status,
            stdout: out.join().unwrap_or_default(),
            stderr: err.join().unwrap_or_default(),
        })
    }
}

/// What `inspect` tells about a container: its image and its mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerInfo {
    pub image_id: String,
    pub mounts: Vec<Mount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Mount {
    /// `bind`, `volume`, `tmpfs`...
    #[serde(rename = "Type", default)]
    pub kind: String,
    #[serde(rename = "Source", default)]
    pub source: String,
    #[serde(rename = "Destination", default)]
    pub destination: String,
}

impl ContainerInfo {
    /// The bind mounts whose source is a directory of this machine, as path mappings: the
    /// container reads these files from here, so does the server, without copying them.
    pub fn binds(&self) -> Vec<PathMapping> {
        let mut binds: Vec<PathMapping> = self
            .mounts
            .iter()
            .filter(|m| m.kind == "bind" && m.destination.starts_with('/') && Path::new(&m.source).is_dir())
            .map(|m| PathMapping {
                container: m.destination.trim_end_matches('/').to_string(),
                host: m.source.clone(),
            })
            .filter(|m| !m.container.is_empty())
            .collect();
        binds.sort_by(|a, b| a.container.cmp(&b.container));
        binds
    }

    /// The named volume (or other mount that is not a bind of this machine) `path` is in.
    fn volume_of(&self, path: &str) -> Option<&Mount> {
        self.mounts
            .iter()
            .filter(|m| {
                path.strip_prefix(m.destination.trim_end_matches('/'))
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .max_by_key(|m| m.destination.len())
    }
}

impl DockerExec {
    /// The image the container runs and its mounts. Works on a stopped container; never enters it.
    pub fn inspect(&self) -> Result<ContainerInfo, String> {
        let output = cli_command(&self.cli)
            .args([
                "inspect",
                "--type",
                "container",
                "--format",
                "{{.Image}}\n{{json .Mounts}}",
                &self.container,
            ])
            .stdin(Stdio::null())
            .output_within(DOCKER_TIMEOUT)
            .map_err(|e| format!("cannot run {}: {e}", self.cli.join(" ")))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        let id = lines.next().unwrap_or("").trim().to_string();
        if !output.status.success() || id.is_empty() {
            return Err(format!(
                "cannot inspect container '{}': {}",
                self.container,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let mounts = lines
            .next()
            .and_then(|line| serde_json::from_str::<Vec<Mount>>(line.trim()).ok())
            .unwrap_or_default();
        Ok(ContainerInfo { image_id: id, mounts })
    }

    pub fn image_id(&self) -> Result<String, String> {
        self.inspect().map(|info| info.image_id)
    }

    /// What the container changed since it was created (`docker diff`), one path a line after
    /// its kind. Never enters the container, but takes seconds (2.7 s for `odoo-bot18-odoo`):
    /// only a cold start waits for it, warm starts check in the background (`CopyCheck`).
    pub fn diff(&self) -> Result<String, String> {
        let output = cli_command(&self.cli)
            .args(["diff", &self.container])
            .stdin(Stdio::null())
            .output_within(LONG_TIMEOUT)
            .map_err(|e| format!("cannot run {}: {e}", self.cli.join(" ")))?;
        if !output.status.success() {
            return Err(format!(
                "cannot list the changes of container '{}': {}",
                self.container,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// `fingerprint` of the changes of the container in `paths`.
    pub fn changes_in(&self, paths: &[String], excluded: &[&str]) -> Result<String, String> {
        if paths.is_empty() {
            return Ok(String::new());
        }
        Ok(fingerprint(&diff_of_start(self)?, paths, excluded))
    }
}

/// The changes of `diff` (`DockerExec::diff`) in `paths` (a package installed in the running
/// container...), as a fingerprint: empty when nothing changed there. Bytecode and the top-level
/// entries of `excluded` (the packages read from `odoo_path`) do not count.
fn fingerprint(diff: &str, paths: &[String], excluded: &[&str]) -> String {
    let listed: HashSet<&str> = diff.lines().filter_map(|line| line.get(2..)).collect();
    // a directory is listed as changed when anything in it is: only what changed in it counts
    let has_child = |path: &str| {
        listed
            .iter()
            .any(|other| other.len() > path.len() && other.starts_with(path) && other.as_bytes()[path.len()] == b'/')
    };
    let mut changes: Vec<&str> = listed
        .iter()
        .copied()
        .filter(|changed| !has_child(changed))
        .filter(|changed| !changed.contains("/__pycache__") && !changed.ends_with(".pyc"))
        .filter(|changed| {
            paths.iter().any(|path| {
                changed.strip_prefix(path.as_str()).is_some_and(|rest| {
                    let top = rest.trim_start_matches('/').split('/').next().unwrap_or("");
                    rest.starts_with('/') && !excluded.contains(&top)
                })
            })
        })
        .collect();
    if changes.is_empty() {
        return String::new();
    }
    changes.sort_unstable();
    let mut hasher = FxHasher::default();
    changes.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// A check, after a start that used copies of the container, that the container did not change
/// the copied directories since (`docker diff`, too slow for the start itself). A copy out of
/// date is marked so (`run_checks`): it is copied again at the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyCheck {
    docker: DockerExec,
    kind: CheckKind,
    paths: Vec<String>,
    excluded: Vec<String>,
    layer: String,
    stale: CopyOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckKind {
    /// What the container changed in its own layer (`docker diff`, `fingerprint`).
    Diff,
    /// The names in directories of volumes, which `docker diff` does not see (`volume_listing`).
    Listing,
}

impl CopyCheck {
    /// The state of the copied directories now: to compare with `layer`.
    fn current(&self, diff: impl FnOnce(&DockerExec) -> Result<String, String>) -> Result<String, String> {
        match self.kind {
            CheckKind::Diff => {
                let excluded: Vec<&str> = self.excluded.iter().map(String::as_str).collect();
                Ok(fingerprint(&diff(&self.docker)?, &self.paths, &excluded))
            }
            CheckKind::Listing => volume_listing(&self.docker, &self.paths),
        }
    }
}

/// The names under `paths` (directories of volumes of the container), without bytecode, as a
/// fingerprint: installing, upgrading or removing a package changes them (its `*.dist-info`).
/// Runs `find` in the container (POSIX options only), so only after the start or for a cold one.
fn volume_listing(docker: &DockerExec, paths: &[String]) -> Result<String, String> {
    if paths.is_empty() {
        return Ok(String::new());
    }
    let output = cli_command(&docker.cli)
        .args(["exec", &docker.container, "find"])
        .args(paths)
        .args(["-name", "__pycache__", "-prune", "-o", "-print"])
        .stdin(Stdio::null())
        .output_within(LONG_TIMEOUT)
        .map_err(|e| {
            format!(
                "cannot list {} in container '{}': {e}",
                paths.join(", "),
                docker.container
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "cannot list {} in container '{}': {}",
            paths.join(", "),
            docker.container,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut names: Vec<&str> = stdout.lines().filter(|l| !l.ends_with(".pyc")).collect();
    names.sort_unstable();
    let mut hasher = FxHasher::default();
    names.hash(&mut hasher);
    Ok(format!("{:016x}", hasher.finish()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CopyOf {
    /// The environment of this cache file (`complete: false` when out of date).
    Env(PathBuf),
    /// This copy of Odoo or addons (its `COPY_MARKER` removed when out of date).
    Tree(PathBuf),
}

thread_local! {
    /// The checks asked for by the start running in this thread (the configuration and the
    /// environment are resolved in the thread that then takes them: `SyncOdoo::init`).
    static PENDING_CHECKS: std::cell::RefCell<Vec<CopyCheck>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    /// The copies are checked before they are used, not in the background: for a run that ends
    /// after its analysis (`--parse`, which starts in one thread), where a restart would come too late.
    static CHECK_AT_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// For the starts of this thread (see `CHECK_AT_START`).
pub fn check_copies_at_start(at_start: bool) {
    CHECK_AT_START.with(|c| c.set(at_start));
}

thread_local! {
    /// The start this thread is in (`new_start`): 0 before any.
    static START: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// `docker diff` of each container during the current start: listed once (seconds each).
    static DIFFS: std::cell::RefCell<Vec<(DockerExec, Result<String, String>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A start (or restart) of the server begins in this thread: the changes of the containers are
/// listed again, once.
pub fn new_start() {
    START.with(|s| s.set(s.get() + 1));
    DIFFS.with(|d| d.borrow_mut().clear());
}

/// `DockerExec::diff`, once per start (each time outside a start).
fn diff_of_start(docker: &DockerExec) -> Result<String, String> {
    if START.with(|s| s.get()) == 0 {
        return docker.diff();
    }
    if let Some(diff) = DIFFS.with(|d| {
        d.borrow()
            .iter()
            .find(|(d, _)| d == docker)
            .map(|(_, diff)| diff.clone())
    }) {
        return diff;
    }
    let diff = docker.diff();
    DIFFS.with(|d| d.borrow_mut().push((docker.clone(), diff.clone())));
    diff
}

/// Whether the copies `check` is about are up to date: checked now (`check_copies_at_start`),
/// else assumed and checked after the start (`take_pending_checks`). The error of `docker diff`
/// when it cannot tell: the copies are used as they are.
fn copies_are_current(check: CopyCheck) -> Result<bool, String> {
    if !CHECK_AT_START.with(|c| c.get()) {
        defer_check(check);
        return Ok(true);
    }
    Ok(check.current(diff_of_start)? == check.layer)
}

fn defer_check(check: CopyCheck) {
    PENDING_CHECKS.with(|pending| {
        let mut pending = pending.borrow_mut();
        if !pending.contains(&check) {
            pending.push(check);
        }
    });
}

/// The checks the starts of this thread asked for since the last call, to run in the background
/// (`run_checks`).
pub fn take_pending_checks() -> Vec<CopyCheck> {
    PENDING_CHECKS.with(|pending| std::mem::take(&mut *pending.borrow_mut()))
}

/// Runs the checks, one `docker diff` per container: the messages of the copies out of date,
/// which are marked so (copied again at the next start).
pub fn run_checks(checks: Vec<CopyCheck>) -> Vec<String> {
    let mut stale = vec![];
    let mut diffs: Vec<(DockerExec, Result<String, String>)> = vec![];
    for check in checks {
        let current = check.current(|docker| match diffs.iter().find(|(d, _)| d == docker) {
            Some((_, diff)) => diff.clone(),
            None => {
                let diff = docker.diff();
                diffs.push((docker.clone(), diff.clone()));
                diff
            }
        });
        // cannot tell (container stopped...): the copies stay
        match current {
            Ok(current) if current != check.layer => {}
            _ => continue,
        }
        let marked = match &check.stale {
            CopyOf::Env(file) => file
                .parent()
                .and_then(Path::parent)
                .and_then(|root| {
                    let _lock = lock_cache(root).ok()?;
                    let mut cached = read_cache(file)?;
                    let recorded = match check.kind {
                        CheckKind::Diff => &cached.layer,
                        CheckKind::Listing => &cached.volumes_listing,
                    };
                    if *recorded != check.layer {
                        return None;
                    }
                    cached.complete = false;
                    cached.notes.push(format!(
                        "{CHANGED_NOTE} container '{}' changed since they were copied",
                        check.docker.container
                    ));
                    write_atomic(file, &serde_json::to_vec_pretty(&cached).ok()?).ok()
                })
                .is_some(),
            CopyOf::Tree(copy) => {
                let root = copy
                    .ancestors()
                    .find(|a| a.file_name().is_some_and(|n| n == "trees"))
                    .and_then(Path::parent);
                let _lock = root.and_then(|root| lock_cache(root).ok());
                fs::read_to_string(copy.join(LAYER_FILE)).unwrap_or_default() == check.layer
                    && fs::remove_file(copy.join(COPY_MARKER)).is_ok()
            }
        };
        if marked {
            stale.push(format!(
                "the files of container '{}' changed in {} since they were copied: they are copied again at the next start",
                check.docker.container, check.paths.join(", ")
            ));
        }
    }
    stale
}

/// The note of an environment `run_checks` found out of date.
const CHANGED_NOTE: &str = "the copied files of";

/// In a copy of Odoo or addons: the fingerprint of the changes of the container there when it
/// was copied.
const LAYER_FILE: &str = ".ols-layer";

/// A `docker`/`podman` command line `ContainerCommand::parse` does not understand: it runs as
/// a plain command, without the container handling.
pub fn unrecognized_container_command(command: &[String]) -> Option<String> {
    let name = command
        .iter()
        .take(4)
        .find_map(|w| program_name(w).filter(|n| matches!(*n, "docker" | "podman")))?;
    ContainerCommand::parse(command).is_none().then(|| {
        format!(
            "'{}' is not recognized as '{name} [compose] exec [options] <container or service> <python>': the \
             container handling (copy of sys.path, cache) is off and sys.path entries are looked up on this machine",
            command.join(" ")
        )
    })
}

#[derive(Debug, Deserialize)]
struct Probe {
    version_info: Vec<u64>,
    #[serde(default = "linux")]
    platform: String,
    ext_suffixes: Vec<String>,
    sys_path: Vec<String>,
    #[serde(default)]
    entries: std::collections::HashMap<String, Vec<String>>,
}

/// Runs the probe; `with_entries` also lists each `sys.path` directory (for the copies).
fn run_probe(command: &[String], with_entries: bool) -> Result<Probe, String> {
    let (program, args) = command.split_first().ok_or("empty Python command")?;
    let output = Command::new(program)
        .args(args)
        .args(["-c", PROBE_SCRIPT])
        .args(with_entries.then_some("entries"))
        .stdin(Stdio::null())
        .output_within(LONG_TIMEOUT)
        .map_err(|e| format!("cannot run '{}': {e}", command.join(" ")))?;
    if !output.status.success() {
        return Err(format!(
            "'{}' failed: {}",
            command.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Wrappers may print before the interpreter: the probe's JSON is the last line.
    let line = stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    serde_json::from_str(line.trim()).map_err(|e| format!("unexpected output of '{}': {e}", command.join(" ")))
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedEnv {
    format: u32,
    /// Checked on read, with `mappings`: a collision of `cache_key` is then a cache miss.
    command: Vec<String>,
    mappings: Vec<PathMapping>,
    image_id: String,
    /// Every `sys.path` entry that had to be copied was copied. An incomplete environment
    /// is used only as a fallback: the next start probes and copies again.
    complete: bool,
    env: PythonEnv,
    notes: Vec<String>,
    /// The bind mounts of the container used as path mappings (`ContainerInfo::binds`).
    #[serde(default)]
    binds: Vec<PathMapping>,
    /// `DockerExec::changes_in` the copied directories when they were copied.
    #[serde(default)]
    layer: String,
    /// The copied directories in volumes of the container, and their `volume_listing`.
    #[serde(default)]
    volumes: Vec<String>,
    #[serde(default)]
    volumes_listing: String,
}

impl CachedEnv {
    /// The directory of the copies: per image, and per change of the container in them.
    fn copies_dir_name(&self) -> String {
        copies_dir_name(&self.image_id, &self.layer, &self.volumes_listing)
    }

    /// The container directories this environment reads from its copies.
    fn copied_paths(&self, cache_root: &Path) -> Vec<String> {
        let fs_root = cache_root.join("images").join(self.copies_dir_name()).join("fs");
        self.env
            .sys_path
            .iter()
            .filter_map(|p| Path::new(p).strip_prefix(&fs_root).ok())
            .map(|rest| format!("/{}", rest.to_string_lossy()))
            .collect()
    }
}

fn copies_dir_name(image_id: &str, layer: &str, volumes_listing: &str) -> String {
    match (layer.is_empty(), volumes_listing.is_empty()) {
        (true, true) => image_dir_name(image_id),
        (false, true) => format!("{}-{layer}", image_dir_name(image_id)),
        _ => format!("{}-{layer}{volumes_listing}", image_dir_name(image_id)),
    }
}

fn cache_key(command: &[String], mappings: &[PathMapping]) -> String {
    let mut hasher = FxHasher::default();
    command.hash(&mut hasher);
    mappings.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The image directory name: the digest without its `sha256:` prefix.
fn image_dir_name(image_id: &str) -> String {
    image_id
        .rsplit(':')
        .next()
        .unwrap_or(image_id)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

fn linux() -> String {
    S!("linux")
}

fn read_cache(file: &Path) -> Option<CachedEnv> {
    let cached: CachedEnv = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    (cached.format == CACHE_FORMAT).then_some(cached)
}

/// Resolves the environment of `command` (the interpreter and its arguments).
/// `cache_root` holds the cached environments and the copies of container directories;
/// without it a container's unmapped `sys.path` entries are skipped.
pub fn resolve(
    command: &[String],
    mappings: &[PathMapping],
    cache_root: Option<&Path>,
) -> Result<ResolvedPythonEnv, String> {
    match ContainerCommand::parse(command) {
        Some(docker) => resolve_docker(&docker, command, mappings, cache_root),
        None => {
            let note = unrecognized_container_command(command);
            let mut resolved = resolve_local(command, mappings).map_err(|e| match &note {
                Some(note) => format!("{e} ({note})"),
                None => e,
            })?;
            resolved.notes.splice(0..0, note);
            Ok(resolved)
        }
    }
}

fn resolve_local(command: &[String], mappings: &[PathMapping]) -> Result<ResolvedPythonEnv, String> {
    let probe = run_probe(command, false)?;
    let mut notes = vec![];
    let mut sys_path = vec![];
    for path in probe.sys_path {
        let host = map_path(&path, mappings).unwrap_or_else(|| path.clone());
        if Path::new(&host).is_dir() {
            sys_path.push(host);
        } else {
            notes.push(format!(
                "sys.path entry '{path}' skipped: '{host}' is not a directory here"
            ));
        }
    }
    Ok(ResolvedPythonEnv {
        env: PythonEnv {
            version: probe.version_info,
            platform: probe.platform,
            ext_suffixes: probe.ext_suffixes,
            sys_path,
        },
        from_cache: false,
        notes,
    })
}

/// The cached environment, used because the container cannot give a fresh one.
fn cache_fallback(cached: CachedEnv, why: &str) -> ResolvedPythonEnv {
    let mut notes = cached.notes;
    notes.push(format!(
        "{why}; using the environment cached for image {}{}",
        cached.image_id,
        if cached.complete { "" } else { " (incomplete)" }
    ));
    ResolvedPythonEnv {
        env: cached.env,
        from_cache: true,
        notes,
    }
}

fn resolve_docker(
    container: &ContainerCommand,
    command: &[String],
    mappings: &[PathMapping],
    cache_root: Option<&Path>,
) -> Result<ResolvedPythonEnv, String> {
    let cache_file = cache_root.map(|root| root.join("envs").join(format!("{}.json", cache_key(command, mappings))));
    let cached = cache_file
        .as_deref()
        .and_then(read_cache)
        .filter(|c| c.command == command && c.mappings == mappings);
    let usable = |c: &CachedEnv| c.env.sys_path.iter().all(|p| Path::new(p).is_dir());
    let (docker, info) = match container
        .resolve()
        .and_then(|docker| docker.inspect().map(|info| (docker, info)))
    {
        Ok(found) => found,
        Err(err) => return cached.map(|c| cache_fallback(c, &err)).ok_or(err),
    };
    let image_id = info.image_id.clone();
    let binds = info.binds();
    // bind mounts first: an explicit mapping of the same directory wins (`map_path`)
    let explicit_mappings = mappings;
    let all_mappings: Vec<PathMapping> = binds.iter().chain(mappings).cloned().collect();
    let mappings = all_mappings.as_slice();
    let docker = &docker;
    let mut layer_notes = vec![];
    if let Some(c) = &cached
        && c.complete
        && c.image_id == image_id
        && c.binds == binds
        && usable(c)
    {
        // a package installed in the running container since
        let copied = cache_root.map(|root| c.copied_paths(root)).unwrap_or_default();
        let current = match &cache_file {
            Some(file) if !copied.is_empty() => copies_are_current(CopyCheck {
                docker: docker.clone(),
                kind: CheckKind::Diff,
                paths: copied.clone(),
                excluded: NOT_COPIED_PACKAGES.iter().map(|s| s.to_string()).collect(),
                layer: c.layer.clone(),
                stale: CopyOf::Env(file.clone()),
            })
            .and_then(|current| {
                if !current || c.volumes.is_empty() {
                    Ok(current)
                } else {
                    // the volumes, which `docker diff` does not see
                    copies_are_current(CopyCheck {
                        docker: docker.clone(),
                        kind: CheckKind::Listing,
                        paths: c.volumes.clone(),
                        excluded: vec![],
                        layer: c.volumes_listing.clone(),
                        stale: CopyOf::Env(file.clone()),
                    })
                }
            }),
            _ => Ok(true),
        };
        match current {
            Ok(true) => {
                return Ok(ResolvedPythonEnv {
                    env: c.env.clone(),
                    from_cache: true,
                    notes: c.notes.clone(),
                });
            }
            Ok(false) => layer_notes.push(format!(
                "{CHANGED_NOTE} container '{}' changed in {}: copied again",
                docker.container,
                copied.join(", ")
            )),
            Err(err) => {
                let mut notes = c.notes.clone();
                notes.push(format!("{err}: the copies are used as they are"));
                return Ok(ResolvedPythonEnv {
                    env: c.env.clone(),
                    from_cache: true,
                    notes,
                });
            }
        }
    }
    if let Some(c) = &cached
        && c.image_id == image_id
        && !c.complete
        && c.notes.iter().any(|n| n.starts_with(CHANGED_NOTE))
    {
        layer_notes.push(format!(
            "{CHANGED_NOTE} container '{}' changed: copied again",
            docker.container
        ));
    }
    let probe = match run_probe(command, true) {
        Ok(probe) => probe,
        // A new image, but the container cannot be entered (stopped, crashed): the copies
        // of the previous image are still there.
        Err(err) => {
            return match cached {
                Some(c) if usable(&c) => Ok(cache_fallback(
                    c,
                    &format!("{err} (image {image_id} is not copied yet)"),
                )),
                _ => Err(err),
            };
        }
    };
    // `notes` are cached with the environment; `copy_notes` only concern this run.
    let mut notes = vec![];
    let mut copy_notes = vec![];
    // Held while copying, writing the cache and removing unused copies.
    let _lock = match cache_root.map(lock_cache).transpose() {
        Ok(lock) => lock,
        Err(err) => {
            copy_notes.push(format!("cannot lock the cache: {err}"));
            None
        }
    };
    // Parents first: a nested entry (`.../python3.12/lib-dynload`) is then already copied.
    let mut to_copy: Vec<&String> = probe
        .sys_path
        .iter()
        .filter(|p| map_path(p, mappings).is_none())
        .collect();
    to_copy.sort_by_key(|p| p.len());
    let layer = match docker.changes_in(
        &to_copy.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        NOT_COPIED_PACKAGES,
    ) {
        Ok(layer) => layer,
        Err(err) => {
            notes.push(err);
            String::new()
        }
    };
    // in volumes: `docker diff` does not see their changes, their names are listed instead
    let volumes: Vec<String> = to_copy
        .iter()
        .filter(|p| info.volume_of(p).is_some())
        .map(|p| p.to_string())
        .collect();
    let volumes_listing = match volume_listing(docker, &volumes) {
        Ok(listing) => listing,
        Err(err) => {
            notes.push(err);
            String::new()
        }
    };
    let image_dir = cache_root.map(|root| {
        root.join("images")
            .join(copies_dir_name(&image_id, &layer, &volumes_listing))
    });
    let mut copied: HashSet<&str> = HashSet::new();
    let mut copy_failed = false;
    if let Some(image_dir) = &image_dir {
        for path in to_copy {
            if Path::new(path.as_str()).parent().is_none() {
                notes.push(format!(
                    "sys.path entry '{path}' skipped: refusing to copy a filesystem root"
                ));
                continue;
            }
            if is_copied(image_dir, path) {
                copied.insert(path.as_str());
                continue;
            }
            let dest = copy_destination(image_dir, path);
            match copy_from_container(
                docker,
                path,
                &dest,
                &probe.ext_suffixes,
                probe.entries.get(path.as_str()),
                NOT_COPIED_PACKAGES,
            ) {
                Ok(stats) => {
                    copy_notes.extend(stats.fallback);
                    copy_notes.push(format!(
                        "copied '{path}' from container '{}' to '{}' ({} files, {} extension placeholders{})",
                        docker.container,
                        dest.display(),
                        stats.files,
                        stats.placeholders,
                        if stats.skipped_packages.is_empty() {
                            String::new()
                        } else {
                            format!(", without {}", stats.skipped_packages.join(", "))
                        }
                    ));
                    copied.insert(path.as_str());
                }
                Err(err) => {
                    copy_failed = true;
                    copy_notes.push(format!("sys.path entry '{path}' skipped: {err}"));
                }
            }
        }
    }
    if copy_failed {
        copy_notes.push(S!(
            "a copy failed: the environment is used for this start, and copied again at the next one"
        ));
    }
    let mut sys_path = vec![];
    for path in &probe.sys_path {
        if let Some(host) = map_path(path, mappings) {
            if Path::new(&host).is_dir() {
                sys_path.push(host);
            } else {
                notes.push(format!(
                    "sys.path entry '{path}' skipped: mapped path '{host}' is not a directory"
                ));
            }
        } else if let Some(image_dir) = &image_dir {
            if copied.contains(path.as_str()) {
                sys_path.push(copy_destination(image_dir, path).to_string_lossy().into_owned());
            }
        } else {
            notes.push(format!(
                "sys.path entry '{path}' skipped: no cache directory to copy it to"
            ));
        }
    }
    let env = PythonEnv {
        version: probe.version_info,
        platform: probe.platform,
        ext_suffixes: probe.ext_suffixes,
        sys_path,
    };
    if let (Some(root), Some(file)) = (cache_root, &cache_file) {
        // Written also when incomplete: it keeps the copies of this image referenced, so
        // another server does not remove them, and it is the fallback of the next start.
        let cached = CachedEnv {
            format: CACHE_FORMAT,
            command: command.to_vec(),
            mappings: explicit_mappings.to_vec(),
            image_id: image_id.clone(),
            complete: !copy_failed,
            env: env.clone(),
            notes: notes.clone(),
            binds: binds.clone(),
            layer: layer.clone(),
            volumes: volumes.clone(),
            volumes_listing: volumes_listing.clone(),
        };
        let written = fs::create_dir_all(root.join("envs"))
            .and_then(|_| write_atomic(file, &serde_json::to_vec_pretty(&cached).unwrap_or_default()));
        if let Err(err) = written {
            notes.push(format!("cannot write the cache '{}': {err}", file.display()));
        }
        remove_unused_images(root);
    }
    notes.splice(0..0, layer_notes);
    notes.extend(copy_notes);
    Ok(ResolvedPythonEnv {
        env,
        from_cache: false,
        notes,
    })
}

/// Held while copying, writing the cache and removing unused copies: a server never
/// removes or replaces a copy another one is writing. Warm starts only read and take no lock.
fn lock_cache(root: &Path) -> std::io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("lock"))?;
    file.lock()?;
    Ok(file)
}

fn copy_destination(image_dir: &Path, container_path: &str) -> PathBuf {
    let mut dest = image_dir.join("fs");
    for component in Path::new(container_path).components() {
        if let Component::Normal(part) = component {
            dest.push(part);
        }
    }
    dest
}

fn copy_is_complete(dir: &Path) -> bool {
    fs::read_to_string(dir.join(COPY_MARKER)).is_ok_and(|s| s.trim() == CACHE_FORMAT.to_string())
}

/// `path` is in a complete copy: its own, or that of a parent `sys.path` entry.
fn is_copied(image_dir: &Path, path: &str) -> bool {
    let fs_root = image_dir.join("fs");
    let dest = copy_destination(image_dir, path);
    dest.is_dir() && dest.ancestors().take_while(|a| *a != fs_root).any(copy_is_complete)
}

fn write_atomic(file: &Path, content: &[u8]) -> std::io::Result<()> {
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, content)?;
    fs::rename(&tmp, file)
}

/// Removes the copies of images no cached environment refers to anymore, complete or not.
fn remove_unused_images(root: &Path) {
    let Ok(entries) = fs::read_dir(root.join("envs")) else {
        return;
    };
    let cached: Vec<CachedEnv> = entries.flatten().filter_map(|e| read_cache(&e.path())).collect();
    let used_copies: HashSet<String> = cached.iter().map(CachedEnv::copies_dir_name).collect();
    let used_images: HashSet<String> = cached.iter().map(|c| image_dir_name(&c.image_id)).collect();
    if let Ok(images) = fs::read_dir(root.join("images")) {
        for image in images.flatten() {
            if !used_copies.contains(image.file_name().to_string_lossy().as_ref()) {
                let _ = fs::remove_dir_all(image.path());
            }
        }
    }
    // the copies of Odoo and addons of images no environment uses anymore
    if let Ok(trees) = fs::read_dir(root.join("trees")) {
        for tree in trees.flatten() {
            let name = tree.file_name().to_string_lossy().into_owned();
            if !used_images.contains(name.split('-').next().unwrap_or("")) {
                let _ = fs::remove_dir_all(tree.path());
            }
        }
    }
}

#[derive(Debug, Default)]
struct CopyStats {
    files: usize,
    placeholders: usize,
    skipped_packages: Vec<String>,
    /// Why the copy streamed the whole directory (`docker cp`) instead of using `tar`.
    fallback: Option<String>,
}

static COPY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Copies the container directory `path` into `dest`. Bytecode is skipped and compiled
/// extensions become empty files: the server only needs to know they exist. The copy
/// lands in a temporary directory, gets `COPY_MARKER` and is renamed at the end: a
/// directory without the marker of this `CACHE_FORMAT` is copied again. Called under the
/// cache lock.
fn copy_from_container(
    docker: &DockerExec,
    path: &str,
    dest: &Path,
    ext_suffixes: &[String],
    entries: Option<&Vec<String>>,
    excluded: &[&str],
) -> Result<CopyStats, String> {
    let parent = dest.parent().ok_or("invalid destination")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(
        ".ols-tmp-{}-{}",
        std::process::id(),
        COPY_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = extract_container_dir(docker, path, &tmp, ext_suffixes, entries, excluded).and_then(|stats| {
        fs::write(tmp.join(COPY_MARKER), CACHE_FORMAT.to_string()).map_err(|e| e.to_string())?;
        // An incomplete copy, or the parent directory created for a nested entry.
        if dest.exists() {
            fs::remove_dir_all(dest).map_err(|e| e.to_string())?;
        }
        match fs::rename(&tmp, dest) {
            Ok(()) => Ok(stats),
            // Another server copied it meanwhile (without the lock).
            Err(_) if copy_is_complete(dest) => Ok(stats),
            Err(e) => Err(e.to_string()),
        }
    });
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// Preferably `tar` in the container, which leaves out bytecode and the packages of
/// `NOT_COPIED_PACKAGES` before they are streamed (87 MB instead of 1.5 GB for an Odoo 18
/// image); `docker cp`, which streams everything, when `tar` fails or the directory could
/// not be listed in the container.
fn extract_container_dir(
    docker: &DockerExec,
    path: &str,
    tmp: &Path,
    ext_suffixes: &[String],
    entries: Option<&Vec<String>>,
    excluded: &[&str],
) -> Result<CopyStats, String> {
    fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    let fallback = match entries {
        Some(entries) => {
            let (skipped, kept): (Vec<&String>, Vec<&String>) = entries
                .iter()
                .filter(|e| e.as_str() != "__pycache__")
                .partition(|e| excluded.contains(&e.as_str()));
            let skipped_packages: Vec<String> = skipped.into_iter().cloned().collect();
            if kept.is_empty() {
                return Ok(CopyStats {
                    skipped_packages,
                    ..Default::default()
                });
            }
            let mut args = vec![
                S!("exec"),
                docker.container.clone(),
                S!("tar"),
                S!("-C"),
                path.to_string(),
                S!("-cf"),
                S!("-"),
                S!("--exclude=__pycache__"),
                S!("--exclude=*.pyc"),
            ];
            // `./` keeps a name starting with `-` from being read as an option.
            args.extend(kept.iter().map(|e| format!("./{e}")));
            match stream_archive(&docker.cli, &args, tmp, ext_suffixes, false, excluded) {
                Ok(mut stats) => {
                    stats.skipped_packages = skipped_packages;
                    return Ok(stats);
                }
                Err(err) => {
                    let _ = fs::remove_dir_all(tmp);
                    fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
                    format!(
                        "'tar' in container '{}' failed ({err}): '{path}' copied with '{} cp', which streams the whole directory",
                        docker.container,
                        docker.cli.join(" ")
                    )
                }
            }
        }
        None => format!(
            "no entry list for '{path}' (not listable in the container): copied with '{} cp'",
            docker.cli.join(" ")
        ),
    };
    let args = [S!("cp"), S!("-L"), format!("{}:{path}", docker.container), S!("-")];
    let mut stats = stream_archive(&docker.cli, &args, tmp, ext_suffixes, true, excluded)
        .map_err(|err| format!("{fallback}; {err}"))?;
    stats.fallback = Some(fallback);
    Ok(stats)
}

/// Runs `cli args`, which writes a tar archive to its stdout, and extracts it into `dest`.
fn stream_archive(
    cli: &[String],
    args: &[String],
    dest: &Path,
    ext_suffixes: &[String],
    under_dir_name: bool,
    excluded: &[&str],
) -> Result<CopyStats, String> {
    let cli_name = cli.join(" ");
    let mut child = cli_command(cli)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {cli_name}: {e}"))?;
    let mut stderr = child.stderr.take().unwrap();
    let stderr_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    // stopped when nothing comes for `COPY_INACTIVITY`
    let stdout = child.stdout.take().unwrap();
    let child = std::sync::Arc::new(std::sync::Mutex::new(child));
    let start = Instant::now();
    let last_read = std::sync::Arc::new(AtomicU64::new(0));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let inactivity = limit(COPY_INACTIVITY);
    let watchdog = {
        let (child, last_read, done) = (child.clone(), last_read.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
                let idle = start
                    .elapsed()
                    .saturating_sub(Duration::from_millis(last_read.load(Ordering::Relaxed)));
                if idle >= inactivity {
                    let _ = child.lock().unwrap().kill();
                    return true;
                }
            }
            false
        })
    };
    struct Active<R> {
        inner: R,
        start: Instant,
        last_read: std::sync::Arc<AtomicU64>,
    }
    impl<R: Read> Read for Active<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.last_read
                .store(self.start.elapsed().as_millis() as u64, Ordering::Relaxed);
            Ok(n)
        }
    }
    let stats = extract_archive(
        Active {
            inner: stdout,
            start,
            last_read,
        },
        dest,
        ext_suffixes,
        under_dir_name,
        excluded,
    );
    done.store(true, Ordering::Relaxed);
    let stalled = watchdog.join().unwrap_or(false);
    let status = child.lock().unwrap().wait().map_err(|e| e.to_string())?;
    let stderr = stderr_reader.join().unwrap_or_default();
    if stalled {
        return Err(format!(
            "'{cli_name} {}' sent nothing for {} s: stopped",
            args.first().map(String::as_str).unwrap_or(""),
            inactivity.as_secs()
        ));
    }
    if !status.success() {
        return Err(format!(
            "'{cli_name} {}' failed: {}",
            args.first().map(String::as_str).unwrap_or(""),
            stderr.trim()
        ));
    }
    stats
}

/// Extracts an archive into `dest`. `under_dir_name`: the entries are under the copied
/// directory's name (`docker cp`), which is dropped. Any entry that would leave `dest`
/// is ignored, and symbolic links are not created: a link to a directory outside `dest`
/// would let a later entry of the image write through it.
fn extract_archive(
    reader: impl Read,
    dest: &Path,
    ext_suffixes: &[String],
    under_dir_name: bool,
    excluded: &[&str],
) -> Result<CopyStats, String> {
    let mut stats = CopyStats::default();
    let mut archive = tar::Archive::new(reader);
    let strip = |path: &Path| -> Option<PathBuf> {
        let mut components = path.components().filter(|c| !matches!(c, Component::CurDir));
        if under_dir_name {
            components.next();
        }
        let rest: PathBuf = components.collect();
        rest.components()
            .all(|c| matches!(c, Component::Normal(_)))
            .then_some(rest)
    };
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let Some(rel) = entry.path().ok().and_then(|p| strip(&p)) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        if let Some(top) = rel.components().next().and_then(|c| c.as_os_str().to_str())
            && excluded.contains(&top)
        {
            if !stats.skipped_packages.iter().any(|p| p == top) {
                stats.skipped_packages.push(top.to_string());
            }
            continue;
        }
        let name = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if rel.components().any(|c| c.as_os_str() == "__pycache__") || name.ends_with(".pyc") || name.ends_with(".pyo")
        {
            continue;
        }
        let out = dest.join(&rel);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if entry_type.is_file() {
            if ext_suffixes.iter().any(|suffix| name.ends_with(suffix.as_str())) {
                fs::File::create(&out).map_err(|e| e.to_string())?;
                stats.placeholders += 1;
            } else {
                // Written by hand rather than `Entry::unpack`: no permissions, owner or
                // times from the image.
                let mut file = fs::File::create(&out).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut file).map_err(|e| e.to_string())?;
                stats.files += 1;
            }
        } else if entry_type.is_hard_link()
            && let Some(target) = entry.link_name().ok().flatten().and_then(|t| strip(&t))
        {
            let _ = fs::copy(dest.join(target), &out);
        }
    }
    Ok(stats)
}

/// What a directory of the container holds: Odoo (`odoo_path`, of which `odoo` and `addons` are
/// read) or addons (`addons_paths`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerTree {
    Odoo,
    Addons,
}

/// Files the server does not read, copied as empty files: it only checks that they exist
/// (an icon in a manifest, a file in a data file).
const TREE_PLACEHOLDERS: &[&str] = &[
    ".so", ".pyd", ".png", ".jpg", ".jpeg", ".gif", ".ico", ".webp", ".bmp", ".svg", ".woff", ".woff2", ".ttf", ".eot",
    ".otf", ".mp3", ".mp4", ".ogg", ".wav", ".pdf", ".zip", ".gz", ".xlsx", ".docx", ".odt", ".ods",
    // translations (748 of the 1.1 GB of Odoo 18's `odoo` and `addons`), maps of pdf.js
    ".po", ".pot", ".bcmap", ".ftl", ".map",
];

/// The directory of this machine to read for the directory `container_path` of the container
/// the Python command enters, when it is not on this machine (`odoo_path`, `addons_paths`), and
/// what the user should know about it:
/// - a bind mount of a directory of this machine: that directory, read live;
/// - in another mount (a named volume): copied at each start, it can change any time;
/// - in the image: copied once per image and per change of the container there (`docker diff`).
///
/// Copies go to `<cache>/trees/<image>[-<change>]/fs/<container path>`, without bytecode, and
/// with empty files for images, fonts and other files the server does not read.
pub fn container_dir_on_host(
    command: &[String],
    container_path: &str,
    tree: ContainerTree,
    cache_root: Option<&Path>,
) -> Result<(String, Vec<String>), String> {
    let container = ContainerCommand::parse(command).ok_or("the Python command does not enter a container")?;
    if !container_path.starts_with('/') || Path::new(container_path).parent().is_none() {
        return Err(format!("'{container_path}' is not a directory of the container"));
    }
    let docker = container.resolve()?;
    let info = docker.inspect()?;
    if let Some(host) = map_path(container_path, &info.binds())
        && Path::new(&host).is_dir()
    {
        return Ok((
            host.clone(),
            vec![format!(
                "'{container_path}' of container '{}' is read from '{host}', which it mounts",
                docker.container
            )],
        ));
    }
    let root = cache_root.ok_or("no cache directory to copy it to")?;
    let volume = info.volume_of(container_path);
    let dir_name = match volume {
        Some(mount) => {
            let mut hasher = FxHasher::default();
            (
                docker.container.as_str(),
                mount.destination.as_str(),
                mount.source.as_str(),
            )
                .hash(&mut hasher);
            format!("{}-volume{:016x}", image_dir_name(&info.image_id), hasher.finish())
        }
        None => image_dir_name(&info.image_id),
    };
    let _lock = lock_cache(root).map_err(|e| format!("cannot lock the cache: {e}"))?;
    let dest = {
        let mut dest = root.join("trees").join(&dir_name).join("fs");
        dest.extend(
            Path::new(container_path)
                .components()
                .filter(|c| matches!(c, Component::Normal(_))),
        );
        dest
    };
    let host = dest.to_string_lossy().into_owned();
    // what is copied, where the changes of the container count
    let copied = match tree {
        ContainerTree::Odoo => vec![format!("{container_path}/odoo"), format!("{container_path}/addons")],
        ContainerTree::Addons => vec![container_path.to_string()],
    };
    let mut notes = vec![];
    if volume.is_none() && copy_is_complete(&dest) {
        // what the container changed there since
        let current = copies_are_current(CopyCheck {
            docker: docker.clone(),
            kind: CheckKind::Diff,
            paths: copied.clone(),
            excluded: vec![],
            layer: fs::read_to_string(dest.join(LAYER_FILE)).unwrap_or_default(),
            stale: CopyOf::Tree(dest.clone()),
        });
        match current {
            Ok(true) => return Ok((host, vec![])),
            Ok(false) => notes.push(format!(
                "the files of container '{}' changed in {}: copied again",
                docker.container,
                copied.join(", ")
            )),
            Err(err) => return Ok((host, vec![format!("{err}: the copy is used as it is")])),
        }
    }
    // before copying: a change during the copy is then seen by the next check
    let layer = if volume.is_none() {
        docker.changes_in(&copied, &[]).unwrap_or_else(|err| {
            notes.push(err);
            String::new()
        })
    } else {
        String::new()
    };
    let listed = cli_command(&docker.cli)
        .args(["exec", &docker.container, "ls", "-1A", container_path])
        .stdin(Stdio::null())
        .output_within(DOCKER_TIMEOUT)
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_string)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        });
    let entries = match tree {
        // only what the server reads of Odoo: never the whole `dist-packages` it may be in
        ContainerTree::Odoo => Some(
            listed
                .unwrap_or_else(|| vec![S!("odoo")])
                .into_iter()
                .filter(|e| e == "odoo" || e == "addons")
                .collect(),
        ),
        ContainerTree::Addons => listed,
    };
    let placeholders: Vec<String> = TREE_PLACEHOLDERS.iter().map(|s| s.to_string()).collect();
    let stats = copy_from_container(&docker, container_path, &dest, &placeholders, entries.as_ref(), &[])?;
    let _ = fs::write(dest.join(LAYER_FILE), &layer);
    notes.extend(stats.fallback);
    notes.push(format!(
        "copied '{container_path}' from container '{}' to '{host}' ({} files, {} placeholders){}",
        docker.container,
        stats.files,
        stats.placeholders,
        if volume.is_some() {
            ", again at each start: it is a volume"
        } else {
            ""
        }
    ));
    Ok((host, notes))
}

/// For the configuration: the directory of this machine for `value`, a directory of the
/// container `python_command` enters (`container_dir_on_host`, its notes logged). `None` when the
/// command enters no container or `value` is not an absolute path.
pub fn config_dir_from_container(
    python_command: &str,
    value: &str,
    tree: ContainerTree,
) -> Option<Result<String, String>> {
    let command = split_command(python_command);
    ContainerCommand::parse(&command)?;
    if !value.starts_with('/') {
        return None;
    }
    Some(
        container_dir_on_host(&command, value, tree, default_cache_root().as_deref()).map(|(host, notes)| {
            for note in notes {
                tracing::info!("{note}");
            }
            host
        }),
    )
}

/// Where the cached environments and container copies live.
pub fn default_cache_root() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("odoo-ls").join("python-env"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[allow(non_snake_case)]
    fn S(s: &str) -> String {
        s.to_string()
    }

    #[test]
    fn splits_commands() {
        assert_eq!(
            split_command("docker exec -i odoo python3"),
            words(&["docker", "exec", "-i", "odoo", "python3"])
        );
        assert_eq!(
            split_command(r#"  "/opt/my python/bin/python"  -X 'a b' c\ d "#),
            words(&["/opt/my python/bin/python", "-X", "a b", "c d"])
        );
        assert_eq!(split_command(""), Vec::<String>::new());
        assert_eq!(split_command("''"), words(&[""]));
    }

    #[test]
    fn parses_docker_exec() {
        let parse = |s: &str| ContainerCommand::parse(&split_command(s)).map(|d| (d.cli.join(" "), d.target));
        let name = |cli: &str, c: &str| Some((S(cli), ContainerRef::Name(S(c))));
        assert_eq!(parse("docker exec -i odoo python3"), name("docker", "odoo"));
        assert_eq!(
            parse("/usr/bin/podman exec -it -u odoo --workdir /tmp -e A=1 --env=B=2 web python3 -I"),
            name("/usr/bin/podman", "web")
        );
        assert_eq!(
            parse("docker exec -iu odoo web python3"),
            name("docker", "web"),
            "grouped flags, the value is the next word"
        );
        assert_eq!(
            parse("docker exec -uodoo web python3"),
            name("docker", "web"),
            "the value is the rest of the word"
        );
        assert_eq!(parse("docker exec -ie A=1 -w/tmp web python3"), name("docker", "web"));
        assert_eq!(parse("docker container exec -i odoo python3"), name("docker", "odoo"));
        assert_eq!(
            parse("docker --context dev exec -i odoo python3"),
            name("docker --context dev", "odoo")
        );
        assert_eq!(
            parse("docker -H tcp://h:2375 --debug exec -i odoo python3"),
            name("docker -H tcp://h:2375 --debug", "odoo")
        );
        assert_eq!(
            parse("sudo -E docker exec -i odoo python3"),
            name("sudo -E docker", "odoo")
        );
        assert_eq!(
            parse("podman exec -l python3"),
            Some((S("podman"), ContainerRef::Latest))
        );
        assert_eq!(
            parse("podman exec -il python3 -I"),
            Some((S("podman"), ContainerRef::Latest))
        );
        assert_eq!(
            parse("docker compose exec -T odoo python3"),
            Some((
                S("docker"),
                ContainerRef::Compose {
                    options: vec![],
                    service: S("odoo"),
                    index: None
                }
            ))
        );
        assert_eq!(
            parse("docker compose -f a.yml --project-directory /p exec -T --index 2 -u odoo web python3"),
            Some((
                S("docker"),
                ContainerRef::Compose {
                    options: words(&["-f", "a.yml", "--project-directory", "/p"]),
                    service: S("web"),
                    index: Some(2)
                }
            ))
        );
        assert_eq!(parse("docker exec odoo"), None, "no interpreter after the container");
        assert_eq!(
            parse("docker compose exec odoo"),
            None,
            "no interpreter after the service"
        );
        assert_eq!(parse("docker compose up -d"), None);
        assert_eq!(parse("docker run -i odoo python3"), None);
        assert_eq!(parse("python3"), None);
        assert_eq!(parse("/opt/docker-python/bin/python exec x y"), None);

        let unrecognized = |s: &str| unrecognized_container_command(&split_command(s));
        assert!(unrecognized("docker run -i odoo python3").is_some());
        assert!(unrecognized("sudo docker compose up").is_some());
        assert!(unrecognized("docker compose exec -T odoo python3").is_none());
        assert!(unrecognized("docker exec -i odoo python3").is_none());
        assert!(unrecognized("python3").is_none());
    }

    #[test]
    fn python_command_takes_precedence_over_python_path() {
        use crate::core::config::{ConfigEntry, ConfigKey};
        let mut config = ConfigEntry::new();
        config.set_str(ConfigKey::PythonPath, S("/usr/bin/python3"));
        assert_eq!(config.python_command(), words(&["/usr/bin/python3"]));
        config.set_str(ConfigKey::PythonCommand, S("docker exec -i odoo python3"));
        assert_eq!(
            config.python_command(),
            words(&["docker", "exec", "-i", "odoo", "python3"])
        );
        config.set_str(ConfigKey::PythonCommand, S("  "));
        assert_eq!(
            config.python_command(),
            words(&["/usr/bin/python3"]),
            "a blank command falls back to python_path"
        );
    }

    #[test]
    fn maps_paths_by_longest_prefix() {
        let mappings = vec![
            PathMapping::parse("/usr/lib/python3=/host/py").unwrap(),
            PathMapping::parse("/usr/lib/python3/dist-packages/=/host/dist").unwrap(),
        ];
        assert_eq!(
            map_path("/usr/lib/python3/dist-packages", &mappings).as_deref(),
            Some("/host/dist")
        );
        assert_eq!(
            map_path("/usr/lib/python3/dist-packages/odoo", &mappings).as_deref(),
            Some("/host/dist/odoo")
        );
        assert_eq!(map_path("/usr/lib/python3/x", &mappings).as_deref(), Some("/host/py/x"));
        assert_eq!(
            map_path("/usr/lib/python312", &mappings),
            None,
            "prefix must end at a path separator"
        );
        assert_eq!(PathMapping::parse("no-separator"), None);
        assert_eq!(PathMapping::parse("=/host"), None);
    }

    /// A local probe with a `sys.path` directory that cannot be listed and a file name
    /// that is not UTF-8: neither fails it.
    #[cfg(unix)]
    #[test]
    fn local_probe_survives_unreadable_dirs_and_non_utf8_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;
        let Some(python) = crate::utils::get_python_command() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("ols-python-env-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (noread, ok) = (root.join("noread"), root.join("ok"));
        fs::create_dir_all(&noread).unwrap();
        fs::create_dir_all(&ok).unwrap();
        fs::write(ok.join("good.py"), "").unwrap();
        fs::write(ok.join(OsStr::from_bytes(b"bad\xff.py")), "").unwrap();
        fs::set_permissions(&noread, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::read_dir(&noread).is_err(); // false when run as root
        let command = vec![
            S("env"),
            format!("PYTHONPATH={}:{}", noread.display(), ok.display()),
            python,
        ];
        let ok_str = ok.to_string_lossy().into_owned();
        let local = resolve(&command, &[], None);
        let probe = run_probe(&command, true);
        fs::set_permissions(&noread, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
        let local = local.unwrap();
        assert!(local.env.sys_path.contains(&ok_str));
        assert!(local.notes.is_empty(), "{:?}", local.notes);
        let probe = probe.unwrap();
        assert_eq!(
            probe.entries[&ok_str],
            vec![S("good.py")],
            "a name that is not UTF-8 is left out"
        );
        if unreadable {
            assert!(!probe.entries.contains_key(noread.to_string_lossy().as_ref()));
        }
    }

    /// A fake `docker` CLI over the directory `ctr/`: `inspect` prints the image ID (or
    /// fails while `stopped` exists), `exec ... python3` runs the probe, `exec <c> tar`
    /// runs tar (or fails while `no_tar` exists) and `cp` streams a directory as tar (or
    /// fails while `no_cp` exists); every `exec` fails while `exec_down` exists. Each kind
    /// of call is counted in a file.
    #[cfg(unix)]
    fn fake_docker(root: &Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let script = r#"#!/bin/sh
D="$(dirname "$0")/.."
[ "$1" = --context ] && shift 2
if [ "$1" = compose ]; then
  shift
  while [ "$1" != ps ] && [ "$1" != exec ]; do shift; done
  if [ "$1" = ps ]; then echo x >> "$D/ps_calls"; [ -f "$D/no_service" ] || echo odoo; exit 0; fi
  set -- exec odoo "$@"
fi
if [ "$1" = ps ]; then echo x >> "$D/ps_calls"; echo odoo; exit 0; fi
case "$1" in
  inspect) [ -f "$D/stopped" ] && { echo "Cannot connect to the Docker daemon" >&2; exit 1; }; [ -f "$D/slow" ] && exec sleep 5; cat "$D/image"; [ ! -f "$D/mounts" ] || cat "$D/mounts";;
  diff) echo x >> "$D/diff_calls"; [ -f "$D/diff" ] && cat "$D/diff"; exit 0;;
  exec)
    [ -f "$D/exec_down" ] && { echo "container is not running" >&2; exit 1; }
    if [ "$3" = ls ]; then ls -1A "$D/ctr$5"; exit $?; fi
    if [ "$3" = find ]; then echo x >> "$D/find_calls"; [ ! -f "$D/listing" ] || cat "$D/listing"; exit 0; fi
    if [ "$3" = tar ]; then
      echo x >> "$D/tar_calls"; [ -f "$D/no_tar" ] && { echo "tar: not found" >&2; exit 127; }
      [ -f "$D/stall" ] && exec sleep 5
      p="$5"; shift 5; cd "$D/ctr$p" && exec tar "$@"
    fi
    echo x >> "$D/exec_calls"; echo "a wrapper banner"
    E=$(ls -1A "$D/ctr/usr/lib/py/site-packages" | sed 's/.*/"&"/' | paste -sd, -)
    echo '{"version_info": [3, 12, 1], "ext_suffixes": [".cpython-312-x86_64-linux-gnu.so", ".abi3.so", ".so"], "sys_path": ["/usr/lib/py/site-packages", "/usr/lib/py/site-packages/nested", "/mnt/extra"], "entries": {"/usr/lib/py/site-packages": ['"$E"']}}';;
  cp) echo x >> "$D/cp_calls"; [ -f "$D/no_cp" ] && { echo "cp failed" >&2; exit 1; }
    src="${3#*:}"; tar -C "$D/ctr$(dirname "$src")" -cf - "$(basename "$src")";;
esac
"#;
        let docker = bin.join("docker");
        fs::write(&docker, script).unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        // A process another test thread forks while the script is being written holds it
        // open for writing until it execs: running it meanwhile fails with ETXTBSY. Once
        // it has run, nothing holds it open anymore.
        for _ in 0..400 {
            match Command::new(&docker)
                .arg("noop")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                _ => break,
            }
        }
        docker.to_string_lossy().into_owned()
    }

    /// A container (`ctr/`) for `fake_docker`, its image ID, a cache directory and a
    /// mapped volume, in a directory of its own (tests run as threads of one process).
    #[cfg(unix)]
    struct Fixture {
        root: PathBuf,
        cache: PathBuf,
        host_extra: PathBuf,
        command: Vec<String>,
        mappings: Vec<PathMapping>,
    }

    #[cfg(unix)]
    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("ols-python-env-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let site = root.join("ctr/usr/lib/py/site-packages");
            fs::create_dir_all(site.join("pkg/__pycache__")).unwrap();
            fs::create_dir_all(site.join("nested")).unwrap();
            fs::write(site.join("pkg/__init__.py"), "x = 1\n").unwrap();
            fs::write(site.join("pkg/__pycache__/__init__.cpython-312.pyc"), "bytecode").unwrap();
            fs::write(site.join("pkg/_speedups.cpython-312-x86_64-linux-gnu.so"), "binary").unwrap();
            fs::write(site.join("nested/inner.py"), "").unwrap();
            // A link out of the copy: not created, a later entry could write through it.
            std::os::unix::fs::symlink(root.join("host"), site.join("escape")).unwrap();
            fs::create_dir_all(site.join("odoo")).unwrap();
            fs::write(site.join("odoo/__init__.py"), "").unwrap();
            let host_extra = root.join("host/extra");
            fs::create_dir_all(&host_extra).unwrap();
            fs::write(root.join("image"), "sha256:aaa111\n").unwrap();
            let command = vec![fake_docker(&root), S("exec"), S("-i"), S("odoo"), S("python3")];
            let mappings = vec![PathMapping {
                container: S("/mnt/extra"),
                host: host_extra.to_string_lossy().into_owned(),
            }];
            Self {
                cache: root.join("cache"),
                root,
                host_extra,
                command,
                mappings,
            }
        }

        fn resolve(&self) -> Result<ResolvedPythonEnv, String> {
            resolve(&self.command, &self.mappings, Some(&self.cache))
        }

        fn flag(&self, name: &str) {
            fs::write(self.root.join(name), "").unwrap();
        }

        fn write(&self, name: &str, content: &str) {
            fs::write(self.root.join(name), content).unwrap();
        }

        /// Runs the pending checks (those of this test: each test runs in its own thread).
        fn run_checks(&self) -> Vec<String> {
            let checks = take_pending_checks();
            assert!(
                checks.iter().all(|c| c.docker.cli[0] == self.command[0]),
                "checks of another test in this thread"
            );
            run_checks(checks)
        }

        fn unflag(&self, name: &str) {
            fs::remove_file(self.root.join(name)).unwrap();
        }

        fn set_image(&self, id: &str) {
            fs::write(self.root.join("image"), id).unwrap();
        }

        fn calls(&self, name: &str) -> usize {
            fs::read_to_string(self.root.join(name))
                .map(|s| s.lines().count())
                .unwrap_or(0)
        }

        /// Calls of the probe, of `tar` and of `docker cp`.
        fn counts(&self) -> (usize, usize, usize) {
            (
                self.calls("exec_calls"),
                self.calls("tar_calls"),
                self.calls("cp_calls"),
            )
        }

        /// The copy of the container's `site-packages` for an image.
        fn copy(&self, image: &str) -> PathBuf {
            self.cache.join(format!("images/{image}/fs/usr/lib/py/site-packages"))
        }

        fn cache_file(&self) -> PathBuf {
            self.cache
                .join("envs")
                .join(format!("{}.json", cache_key(&self.command, &self.mappings)))
        }
    }

    #[cfg(unix)]
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn docker_environment_is_probed_once_per_image() {
        let f = Fixture::new("once");
        // Cold start: one probe, one copy with tar (the nested entry comes with its parent).
        let first = f.resolve().unwrap();
        assert!(!first.from_cache);
        assert_eq!(f.counts(), (1, 1, 0));
        assert_eq!(first.env.version, vec![3, 12, 1]);
        let copy = f.copy("aaa111");
        assert_eq!(
            first.env.sys_path,
            vec![
                copy.to_string_lossy().into_owned(),
                copy.join("nested").to_string_lossy().into_owned(),
                f.host_extra.to_string_lossy().into_owned(),
            ]
        );
        assert_eq!(fs::read_to_string(copy.join("pkg/__init__.py")).unwrap(), "x = 1\n");
        assert!(!copy.join("pkg/__pycache__").exists(), "bytecode is not copied");
        assert!(!copy.join("odoo").exists(), "Odoo comes from odoo_path");
        assert!(
            fs::symlink_metadata(copy.join("escape")).is_err(),
            "symbolic links are not created"
        );
        assert_eq!(
            fs::metadata(copy.join("pkg/_speedups.cpython-312-x86_64-linux-gnu.so"))
                .unwrap()
                .len(),
            0,
            "extensions become placeholders"
        );
        assert_eq!(
            fs::read_to_string(copy.join(COPY_MARKER)).unwrap(),
            CACHE_FORMAT.to_string()
        );
        assert!(read_cache(&f.cache_file()).unwrap().complete);

        // Same image: nothing runs in the container.
        let second = f.resolve().unwrap();
        assert!(second.from_cache);
        assert!(
            second.notes.iter().all(|n| !n.starts_with("copied")),
            "copies are not reported again: {:?}",
            second.notes
        );
        assert_eq!(second.env, first.env);
        assert_eq!(f.counts(), (1, 1, 0));

        // New image without tar: probed again, copied with `docker cp` (with the reason),
        // the old copy is removed.
        f.set_image("sha256:bbb222\n");
        f.flag("no_tar");
        let third = f.resolve().unwrap();
        assert!(!third.from_cache);
        assert_eq!(f.counts(), (2, 2, 1));
        assert!(
            third
                .notes
                .iter()
                .any(|n| n.contains("'tar' in container 'odoo' failed") && n.contains("tar: not found")),
            "{:?}",
            third.notes
        );
        let copy = f.copy("bbb222");
        assert!(copy.join("pkg/__init__.py").is_file());
        assert!(!copy.join("pkg/__pycache__").exists() && !copy.join("odoo").exists());
        assert!(!f.cache.join("images/aaa111").exists());

        // Docker unavailable: the cached environment is used, without waiting or failing.
        f.flag("stopped");
        let fourth = f.resolve().unwrap();
        assert!(fourth.from_cache);
        assert_eq!(fourth.env, third.env);
        assert!(fourth.notes.iter().any(|n| n.contains("using the environment cached")));
        assert_eq!(f.calls("exec_calls"), 2);

        // ... but without a cache there is nothing to fall back to.
        assert!(resolve(&f.command, &f.mappings, Some(&f.root.join("empty-cache"))).is_err());
    }

    /// `docker compose exec <service>` and `docker --context x exec`: the container is found with
    /// `ps`, copied and cached like with `docker exec <container>`.
    #[cfg(unix)]
    #[test]
    fn compose_service_and_global_options() {
        let f = Fixture::new("compose");
        let docker = f.command[0].clone();
        for (i, command) in [
            vec![
                docker.clone(),
                S("compose"),
                S("-f"),
                S("x.yml"),
                S("exec"),
                S("-T"),
                S("odoo"),
                S("python3"),
            ],
            vec![
                docker.clone(),
                S("--context"),
                S("dev"),
                S("exec"),
                S("-i"),
                S("odoo"),
                S("python3"),
            ],
        ]
        .into_iter()
        .enumerate()
        {
            let first = resolve(&command, &f.mappings, Some(&f.cache)).unwrap();
            assert!(!first.from_cache, "{command:?}");
            assert!(
                first.env.sys_path[0].ends_with("images/aaa111/fs/usr/lib/py/site-packages"),
                "{:?}",
                first.env.sys_path
            );
            assert!(resolve(&command, &f.mappings, Some(&f.cache)).unwrap().from_cache);
            assert_eq!(f.calls("exec_calls"), i + 1, "one probe per command");
        }
        assert_eq!(f.calls("ps_calls"), 2, "the compose service is looked up at each start");
        // The service has no container (removed): the cached environment is used.
        f.flag("no_service");
        let command = vec![
            docker,
            S("compose"),
            S("-f"),
            S("x.yml"),
            S("exec"),
            S("-T"),
            S("odoo"),
            S("python3"),
        ];
        let down = resolve(&command, &f.mappings, Some(&f.cache)).unwrap();
        assert!(down.from_cache);
        assert!(
            down.notes
                .iter()
                .any(|n| n.contains("cannot find the container of service 'odoo'")),
            "{:?}",
            down.notes
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_is_retried_at_next_start() {
        let f = Fixture::new("failed-copy");
        f.flag("no_tar");
        f.flag("no_cp");
        let first = f.resolve().unwrap();
        assert!(
            first
                .notes
                .iter()
                .any(|n| n.contains("site-packages' skipped") && n.contains("'tar' in container 'odoo' failed")),
            "{:?}",
            first.notes
        );
        assert!(!first.env.sys_path.iter().any(|p| p.contains("images")));
        assert!(!read_cache(&f.cache_file()).unwrap().complete);
        f.unflag("no_tar");
        f.unflag("no_cp");
        let second = f.resolve().unwrap();
        assert!(!second.from_cache, "a failed copy is not served from the cache");
        assert_eq!(f.calls("exec_calls"), 2);
        assert!(second.env.sys_path[0].ends_with("site-packages"));
        assert!(f.resolve().unwrap().from_cache);
    }

    #[cfg(unix)]
    #[test]
    fn incomplete_copies_are_copied_again() {
        let f = Fixture::new("incomplete");
        let copy = f.copy("aaa111");
        fs::create_dir_all(copy.join("nested")).unwrap(); // the parent created for a nested entry
        fs::write(copy.join("stale.py"), "").unwrap(); // ... or a copy of an older format: no marker
        f.resolve().unwrap();
        assert_eq!(
            f.counts(),
            (1, 1, 0),
            "the parent is copied once, the nested entry comes with it"
        );
        assert!(copy.join("pkg/__init__.py").is_file() && !copy.join("stale.py").exists());
        assert_eq!(
            fs::read_to_string(copy.join(COPY_MARKER)).unwrap(),
            CACHE_FORMAT.to_string()
        );
        assert!(
            !copy.join("nested").join(COPY_MARKER).exists(),
            "covered by the parent's marker"
        );
        assert!(f.resolve().unwrap().from_cache);
    }

    #[cfg(unix)]
    #[test]
    fn new_image_with_container_down_uses_the_previous_cache() {
        let f = Fixture::new("down");
        let first = f.resolve().unwrap();
        f.set_image("sha256:ccc333\n");
        f.flag("exec_down");
        let second = f.resolve().unwrap();
        assert!(second.from_cache);
        assert_eq!(second.env, first.env);
        assert!(
            second
                .notes
                .iter()
                .any(|n| n.contains("using the environment cached for image sha256:aaa111")),
            "{:?}",
            second.notes
        );
        assert!(f.cache.join("images/aaa111").is_dir());
        f.unflag("exec_down");
        assert!(
            !f.resolve().unwrap().from_cache,
            "probed and copied once the container is back"
        );
        assert!(f.cache.join("images/ccc333").is_dir() && !f.cache.join("images/aaa111").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cache_of_another_command_is_not_used() {
        let f = Fixture::new("other-command");
        f.resolve().unwrap();
        let mut cached = read_cache(&f.cache_file()).unwrap();
        cached.command = vec![S("other")];
        fs::write(f.cache_file(), serde_json::to_vec(&cached).unwrap()).unwrap();
        assert!(!f.resolve().unwrap().from_cache);
        assert_eq!(f.calls("exec_calls"), 2);
    }

    #[cfg(unix)]
    #[test]
    fn copies_wait_for_the_cache_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        let f = Fixture::new("lock");
        fs::create_dir_all(&f.cache).unwrap();
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(f.cache.join("lock"))
            .unwrap();
        held.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        let (command, mappings, cache) = (f.command.clone(), f.mappings.clone(), f.cache.clone());
        let thread = std::thread::spawn(move || tx.send(resolve(&command, &mappings, Some(&cache)).is_ok()).unwrap());
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "copied while another server holds the lock"
        );
        assert_eq!(f.calls("tar_calls"), 0);
        held.unlock().unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        thread.join().unwrap();
        assert_eq!(f.calls("tar_calls"), 1);
    }

    #[test]
    fn incomplete_environment_keeps_its_copies() {
        let root = std::env::temp_dir().join(format!("ols-python-env-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("envs")).unwrap();
        let cached = CachedEnv {
            format: CACHE_FORMAT,
            command: vec![S("docker")],
            mappings: vec![],
            image_id: S("sha256:xxx"),
            complete: false,
            env: PythonEnv {
                version: vec![3, 12, 0],
                platform: linux(),
                ext_suffixes: vec![],
                sys_path: vec![],
            },
            notes: vec![],
            binds: vec![],
            layer: S(""),
            volumes: vec![],
            volumes_listing: S(""),
        };
        fs::write(root.join("envs/a.json"), serde_json::to_vec(&cached).unwrap()).unwrap();
        for image in ["xxx", "yyy"] {
            fs::create_dir_all(root.join(format!("images/{image}/fs/d"))).unwrap();
            fs::write(root.join(format!("images/{image}/fs/d/f.py")), "").unwrap();
        }
        remove_unused_images(&root);
        let (kept, removed) = (root.join("images/xxx").is_dir(), root.join("images/yyy").exists());
        let _ = fs::remove_dir_all(&root);
        assert!(kept, "the copies of an incomplete environment are in use");
        assert!(!removed);
    }

    /// An archive with entries that try to leave the destination.
    #[cfg(unix)]
    #[test]
    fn extract_archive_stays_in_dest() {
        use std::os::unix::ffi::OsStrExt;
        use tar::EntryType;
        fn raw_entry(b: &mut tar::Builder<Vec<u8>>, name: &[u8], kind: EntryType, link: Option<&[u8]>, data: &[u8]) {
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name); // bypasses the `..` check of `set_path`
            h.set_entry_type(kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            if let Some(link) = link {
                h.set_link_name_literal(link).unwrap();
            }
            h.set_cksum();
            b.append(&h, data).unwrap();
        }
        for under_dir_name in [false, true] {
            let root = std::env::temp_dir().join(format!(
                "ols-python-env-archive-{under_dir_name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            let dest = root.join("dest");
            fs::create_dir_all(&dest).unwrap();
            let prefix: &[u8] = if under_dir_name { b"site-packages/" } else { b"" };
            let named = |n: &[u8]| [prefix, n].concat();
            let mut b = tar::Builder::new(vec![]);
            raw_entry(&mut b, &named(b"../x.py"), EntryType::Regular, None, b"1");
            raw_entry(&mut b, &named(b"a/../../y.py"), EntryType::Regular, None, b"1");
            raw_entry(
                &mut b,
                root.join("abs.py").as_os_str().as_bytes(),
                EntryType::Regular,
                None,
                b"1",
            );
            raw_entry(&mut b, &named(b"ok.py"), EntryType::Regular, None, b"ok");
            raw_entry(&mut b, &named(b"hl_out"), EntryType::Link, Some(b"../../secret"), b"");
            raw_entry(&mut b, &named(b"hl_abs"), EntryType::Link, Some(b"/etc/hostname"), b"");
            raw_entry(&mut b, &named(b"hl_ok"), EntryType::Link, Some(&named(b"ok.py")), b"");
            raw_entry(
                &mut b,
                &named(b"esc"),
                EntryType::Symlink,
                Some(root.join("outside").as_os_str().as_bytes()),
                b"",
            );
            raw_entry(&mut b, &named(b"esc/payload.py"), EntryType::Regular, None, b"1");
            if under_dir_name {
                raw_entry(&mut b, b"site-packages/../../z.py", EntryType::Regular, None, b"1");
            }
            let stats = extract_archive(
                &b.into_inner().unwrap()[..],
                &dest,
                &[],
                under_dir_name,
                NOT_COPIED_PACKAGES,
            )
            .unwrap();
            let mut escaped: Vec<PathBuf> = ["x.py", "y.py", "abs.py", "outside", "secret"]
                .iter()
                .map(|n| root.join(n))
                .collect();
            escaped.push(std::env::temp_dir().join("z.py"));
            escaped.retain(|p| p.exists());
            let links = (dest.join("hl_out").exists(), dest.join("hl_abs").exists());
            let hl_ok = fs::read_to_string(dest.join("hl_ok")).ok();
            let esc_is_dir = fs::symlink_metadata(dest.join("esc"))
                .map(|m| m.is_dir())
                .unwrap_or(false);
            let _ = fs::remove_dir_all(&root);
            assert!(escaped.is_empty(), "written outside dest: {escaped:?}");
            assert_eq!(links, (false, false), "hard links out of dest are not created");
            assert_eq!(hl_ok.as_deref(), Some("ok"));
            assert!(esc_is_dir, "no link: a real directory inside dest");
            // ok.py, esc/payload.py; under a directory name, the absolute name loses its root
            // with the dropped first component and lands inside dest.
            assert_eq!(stats.files, if under_dir_name { 3 } else { 2 });
        }
    }

    /// `pip install` in the running container (`docker diff`): copied again, once; bytecode
    /// written at run time does not count.
    #[cfg(unix)]
    #[test]
    fn packages_installed_in_the_container_are_copied_again() {
        let f = Fixture::new("installed");
        let first = f.resolve().unwrap();
        assert_eq!(f.counts(), (1, 1, 0));
        assert_eq!(
            f.calls("diff_calls"),
            1,
            "a cold start lists the changes before copying"
        );
        // a warm start does not wait for `docker diff`: checked afterwards
        assert!(f.resolve().unwrap().from_cache);
        assert_eq!(f.calls("diff_calls"), 1);
        // bytecode only: the copies are kept
        f.write("diff", "C /usr/lib/py/site-packages/pkg\nA /usr/lib/py/site-packages/pkg/__pycache__/x.cpython-312.pyc\nA /var/log/odoo.log\n");
        assert!(f.run_checks().is_empty());
        assert_eq!(f.calls("diff_calls"), 2);
        assert!(f.resolve().unwrap().from_cache);
        // a package installed: the check marks the copies out of date, copied again at the next start
        let site = f.root.join("ctr/usr/lib/py/site-packages");
        fs::create_dir_all(site.join("newpkg")).unwrap();
        fs::write(site.join("newpkg/__init__.py"), "").unwrap();
        f.write("diff", "C /usr/lib/py/site-packages\nA /usr/lib/py/site-packages/newpkg\nA /usr/lib/py/site-packages/newpkg/__init__.py\n");
        let stale = f.run_checks();
        assert!(
            stale.len() == 1 && stale[0].contains("changed in /usr/lib/py/site-packages"),
            "{stale:?}"
        );
        assert!(f.run_checks().is_empty(), "no check pending");
        let second = f.resolve().unwrap();
        assert!(!second.from_cache);
        assert_eq!(f.counts(), (2, 2, 0));
        assert!(
            second.notes.iter().any(|n| n.starts_with(CHANGED_NOTE)),
            "{:?}",
            second.notes
        );
        assert_ne!(second.env.sys_path[0], first.env.sys_path[0]);
        assert!(Path::new(&second.env.sys_path[0]).join("newpkg/__init__.py").is_file());
        assert!(
            !Path::new(&first.env.sys_path[0]).exists(),
            "the copies before the change are removed"
        );
        // and then from the cache again, the check finding nothing new
        assert!(f.resolve().unwrap().from_cache);
        assert!(f.run_checks().is_empty());
        assert_eq!(f.counts(), (2, 2, 0));
    }

    /// A `sys.path` directory the container bind-mounts from this machine is read there, not copied.
    #[cfg(unix)]
    #[test]
    fn bind_mounts_are_read_in_place() {
        let f = Fixture::new("binds");
        let host_nested = f.root.join("host/nested");
        fs::create_dir_all(&host_nested).unwrap();
        f.write("mounts", &format!("[{{\"Type\":\"bind\",\"Source\":\"{}\",\"Destination\":\"/usr/lib/py/site-packages/nested\"}},{{\"Type\":\"volume\",\"Source\":\"/var/lib/docker/volumes/x\",\"Destination\":\"/var/lib/odoo\"}}]\n", host_nested.display()));
        let resolved = f.resolve().unwrap();
        assert_eq!(resolved.env.sys_path[1], host_nested.to_string_lossy());
        let second = f.resolve().unwrap();
        assert!(
            second.from_cache,
            "{:?} {:?}",
            second.notes,
            fs::read_to_string(f.cache_file())
        );
        // another container of the image, without the mount: not the cached environment
        fs::remove_file(f.root.join("mounts")).unwrap();
        let again = f.resolve().unwrap();
        assert!(!again.from_cache);
        assert!(
            again.env.sys_path[1].ends_with("site-packages/nested")
                && again.env.sys_path[1] != host_nested.to_string_lossy()
        );
    }

    /// `odoo_path` and `addons_paths` of the container: Odoo's `odoo` and `addons` copied once per
    /// image, a volume at each start, a bind mount read in place.
    #[cfg(unix)]
    #[test]
    fn odoo_and_addons_are_taken_from_the_container() {
        let f = Fixture::new("trees");
        let ctr = f.root.join("ctr");
        for (file, content) in [
            ("opt/dist/odoo/release.py", "version_info = (18, 0)\n"),
            ("opt/dist/odoo/addons/base/__manifest__.py", "{}\n"),
            ("opt/dist/requests/__init__.py", "\n"),
            ("mnt/addons/mine/__manifest__.py", "{'name': 'Mine'}\n"),
            ("mnt/addons/mine/static/img/logo.png", "PNGDATA"),
        ] {
            fs::create_dir_all(ctr.join(file).parent().unwrap()).unwrap();
            fs::write(ctr.join(file), content).unwrap();
        }
        let (odoo, notes) =
            container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).unwrap();
        assert!(
            Path::new(&odoo).join("odoo/release.py").is_file()
                && Path::new(&odoo).join("odoo/addons/base/__manifest__.py").is_file()
        );
        assert!(
            !Path::new(&odoo).join("requests").exists(),
            "only what the server reads of Odoo"
        );
        assert!(notes.iter().any(|n| n.starts_with("copied '/opt/dist'")), "{notes:?}");
        assert_eq!(f.calls("tar_calls"), 1);
        assert_eq!(
            container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache))
                .unwrap()
                .0,
            odoo
        );
        assert_eq!(f.calls("tar_calls"), 1, "copied once per image");
        // changed in the container: copied again at the next start
        assert!(f.run_checks().is_empty());
        f.write(
            "diff",
            "C /opt/dist/odoo\nC /opt/dist/odoo/release.py\nA /opt/dist/requests/x.py\n",
        );
        container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).unwrap();
        assert_eq!(f.run_checks().len(), 1);
        fs::write(ctr.join("opt/dist/odoo/release.py"), "version_info = (18, 1)\n").unwrap();
        container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).unwrap();
        assert_eq!(f.calls("tar_calls"), 2);
        assert_eq!(
            fs::read_to_string(Path::new(&odoo).join("odoo/release.py")).unwrap(),
            "version_info = (18, 1)\n"
        );
        container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).unwrap();
        assert!(f.run_checks().is_empty(), "the new copy has the change");
        // what is not copied does not count
        f.write(
            "diff",
            "C /opt/dist/odoo\nC /opt/dist/odoo/release.py\nA /opt/dist/requests/y.py\n",
        );
        container_dir_on_host(&f.command, "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).unwrap();
        assert!(f.run_checks().is_empty());
        assert_eq!(f.calls("tar_calls"), 2);
        fs::remove_file(f.root.join("diff")).unwrap();
        let (addons, _) =
            container_dir_on_host(&f.command, "/mnt/addons", ContainerTree::Addons, Some(&f.cache)).unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&addons).join("mine/__manifest__.py")).unwrap(),
            "{'name': 'Mine'}\n"
        );
        assert_eq!(
            fs::metadata(Path::new(&addons).join("mine/static/img/logo.png"))
                .unwrap()
                .len(),
            0,
            "images become placeholders"
        );
        // a volume: copied again each time
        f.write(
            "mounts",
            "[{\"Type\":\"volume\",\"Source\":\"/var/lib/docker/volumes/addons\",\"Destination\":\"/mnt/addons\"}]\n",
        );
        let tars = f.calls("tar_calls");
        let (volume, _) =
            container_dir_on_host(&f.command, "/mnt/addons", ContainerTree::Addons, Some(&f.cache)).unwrap();
        container_dir_on_host(&f.command, "/mnt/addons", ContainerTree::Addons, Some(&f.cache)).unwrap();
        assert_eq!(f.calls("tar_calls"), tars + 2);
        assert!(Path::new(&volume).join("mine/__manifest__.py").is_file());
        // a bind mount of this machine: read there
        let host_addons = f.root.join("host/addons");
        fs::create_dir_all(&host_addons).unwrap();
        f.write(
            "mounts",
            &format!(
                "[{{\"Type\":\"bind\",\"Source\":\"{}\",\"Destination\":\"/mnt/addons\"}}]\n",
                host_addons.display()
            ),
        );
        assert_eq!(
            container_dir_on_host(&f.command, "/mnt/addons", ContainerTree::Addons, Some(&f.cache))
                .unwrap()
                .0,
            host_addons.to_string_lossy()
        );
        assert_eq!(f.calls("tar_calls"), tars + 2);
        // not a container command
        assert!(container_dir_on_host(&[S("python3")], "/opt/dist", ContainerTree::Odoo, Some(&f.cache)).is_err());
    }

    /// A run that ends after its analysis checks the copies before using them.
    #[cfg(unix)]
    #[test]
    fn copies_are_checked_at_start_for_one_run() {
        let f = Fixture::new("at-start");
        check_copies_at_start(true);
        new_start();
        f.resolve().unwrap();
        assert_eq!(f.calls("diff_calls"), 1);
        assert!(f.resolve().unwrap().from_cache);
        assert_eq!(f.calls("diff_calls"), 1, "listed once per start");
        new_start();
        assert!(f.resolve().unwrap().from_cache);
        assert_eq!(f.calls("diff_calls"), 2, "checked before the copies are used");
        let site = f.root.join("ctr/usr/lib/py/site-packages");
        fs::create_dir_all(site.join("newpkg")).unwrap();
        fs::write(site.join("newpkg/__init__.py"), "").unwrap();
        f.write("diff", "A /usr/lib/py/site-packages/newpkg/__init__.py\n");
        new_start();
        let changed = f.resolve().unwrap();
        check_copies_at_start(false);
        START.with(|s| s.set(0));
        assert!(!changed.from_cache);
        assert!(Path::new(&changed.env.sys_path[0]).join("newpkg/__init__.py").is_file());
        assert!(f.run_checks().is_empty(), "nothing left for the background");
    }

    /// A `sys.path` directory in a volume: `docker diff` does not see it, its names are listed
    /// (`find` in the container) when copied and checked after the start.
    #[cfg(unix)]
    #[test]
    fn volumes_on_sys_path_are_listed() {
        let f = Fixture::new("volumes");
        f.write("mounts", "[{\"Type\":\"volume\",\"Source\":\"/var/lib/docker/volumes/v/_data\",\"Destination\":\"/usr/lib/py/site-packages/nested\"}]\n");
        f.write(
            "listing",
            "/usr/lib/py/site-packages/nested\n/usr/lib/py/site-packages/nested/inner.py\n",
        );
        let first = f.resolve().unwrap();
        assert_eq!(f.calls("find_calls"), 1, "listed before copying");
        assert!(f.resolve().unwrap().from_cache);
        assert_eq!(f.calls("find_calls"), 1, "not at a warm start");
        assert!(f.run_checks().is_empty());
        assert_eq!(f.calls("find_calls"), 2, "after it");
        // a package installed in the volume
        fs::write(f.root.join("ctr/usr/lib/py/site-packages/nested/added.py"), "").unwrap();
        f.write("listing", "/usr/lib/py/site-packages/nested\n/usr/lib/py/site-packages/nested/added.py\n/usr/lib/py/site-packages/nested/inner.py\n");
        assert!(f.resolve().unwrap().from_cache);
        assert_eq!(f.run_checks().len(), 1);
        let second = f.resolve().unwrap();
        assert!(!second.from_cache);
        assert_ne!(second.env.sys_path[0], first.env.sys_path[0]);
        assert!(Path::new(&second.env.sys_path[1]).join("added.py").is_file());
        assert!(f.resolve().unwrap().from_cache);
        assert!(f.run_checks().is_empty());
    }

    /// A daemon that does not answer, a copy that streams nothing: stopped, not waited for.
    #[cfg(unix)]
    #[test]
    fn docker_calls_are_stopped_after_a_time() {
        let f = Fixture::new("timeouts");
        TIMEOUT_OVERRIDE.with(|t| t.set(Some(Duration::from_millis(300))));
        f.flag("stall");
        let started = Instant::now();
        let stalled = f.resolve().unwrap();
        assert!(
            stalled.notes.iter().any(|n| n.contains("sent nothing")),
            "{:?}",
            stalled.notes
        );
        assert_eq!(f.calls("cp_calls"), 1, "the stalled tar is replaced by `docker cp`");
        assert!(read_cache(&f.cache_file()).unwrap().complete);
        f.unflag("stall");
        f.resolve().unwrap();
        f.flag("slow");
        let slow = f.resolve().unwrap();
        assert!(
            slow.from_cache && slow.notes.iter().any(|n| n.contains("no answer")),
            "{:?}",
            slow.notes
        );
        TIMEOUT_OVERRIDE.with(|t| t.set(None));
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    }
}
