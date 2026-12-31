//! Temporary directories, bare repositories that count every push request they receive, the
//! `gh` stand-in, custody and the operator's binding.
use super::targets::git_adapter::{BINDING_FORMAT, Binding, Directory, Environment, Program};
use critx_wire::{Bytes, Digest, Key};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

/// A temporary directory holding every fixture of one test.
#[derive(Debug)]
pub struct Lab {
    _dir: Option<tempfile::TempDir>,
    root: PathBuf,
}
impl Lab {
    pub fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("release-targets-")
            .tempdir()
            .unwrap();
        Self {
            root: dir.path().canonicalize().unwrap(),
            _dir: Some(dir),
        }
    }
    /// A lab another process created; it is not removed when this value is dropped.
    pub fn existing(root: PathBuf) -> Self {
        Self { _dir: None, root }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
    /// True when any retained evidence body contains `text`.
    pub fn evidence_contains(&self, text: &str) -> bool {
        let Ok(entries) = fs::read_dir(self.path("evidence")) else {
            return false;
        };
        entries.filter_map(Result::ok).any(|e| {
            fs::read(e.path())
                .is_ok_and(|body| body.windows(text.len()).any(|w| w == text.as_bytes()))
        })
    }
    /// The operator's binding over this lab: the machine's `git`, the stand-in when given.
    pub fn binding(&self, gh: Option<&Standin>) -> Binding {
        let git = system_program("git");
        let mut programs = BTreeMap::from([("git".to_owned(), git)]);
        if let Some(gh) = gh {
            programs.insert("gh".into(), gh.program());
        }
        Binding {
            format: BINDING_FORMAT.into(),
            programs,
            hosts: BTreeMap::new(),
            sources: BTreeMap::new(),
            scratch: self.path("scratch"),
            evidence: self.path("evidence"),
        }
    }
    pub fn environment(&self, gh: Option<&Standin>) -> Arc<Environment> {
        self.environment_with(self.binding(gh))
    }
    pub fn environment_with(&self, binding: Binding) -> Arc<Environment> {
        Arc::new(Environment::new(binding, Arc::new(Directory(self.path("custody")))).unwrap())
    }
    /// Keep bytes in custody and return their reference.
    pub fn put(&self, key: &str, body: &[u8]) -> Bytes {
        let b = Bytes::of(Key::parse(key).unwrap(), body);
        fs::create_dir_all(self.path("custody")).unwrap();
        fs::write(self.path("custody").join(b.sha256.as_str()), body).unwrap();
        b
    }
    /// The evidence body a reference names.
    pub fn evidence(&self, b: &Bytes) -> Vec<u8> {
        let body = fs::read(self.path("evidence").join(b.sha256.as_str())).unwrap();
        assert_eq!(Bytes::of(b.key.clone(), &body), *b);
        body
    }
    pub fn evidence_json(&self, b: &Bytes) -> Value {
        serde_json::from_slice(&self.evidence(b)).unwrap()
    }
}

/// The absolute path of a program on `PATH`, bound with its current digest.
pub fn system_program(name: &str) -> Program {
    let path = std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|d| d.join(name))
                .find(|p| p.is_file())
        })
        .unwrap();
    let path = fs::canonicalize(path).unwrap();
    Program {
        sha256: sha256_file(&path),
        path,
    }
}
/// The SHA-256 of a text, in hexadecimal digits.
pub fn sha256_text(text: &str) -> String {
    Digest::from_bytes(text.as_bytes())
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned()
}
pub fn sha256_file(path: &Path) -> String {
    Digest::from_reader(File::open(path).unwrap())
        .unwrap()
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned()
}

/// Run the machine's `git` for a fixture, with no user or system configuration and a fixed
/// identity and time.
pub fn git(args: &[&str]) -> String {
    let out = Command::new(system_program("git").path)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-11-01T00:00:00Z")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_DATE", "2026-11-01T00:00:00Z")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A work repository with the files written and committed in order; returns each commit.
pub fn repository(dir: &Path, commits: &[&[(&str, Option<&str>)]]) -> Vec<String> {
    let d = dir.display().to_string();
    git(&["init", "--quiet", "--initial-branch=main", &d]);
    let mut made = Vec::new();
    for (n, files) in commits.iter().enumerate() {
        for (path, content) in *files {
            let file = dir.join(path);
            match content {
                Some(text) => {
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    fs::write(&file, text).unwrap();
                    git(&["-C", &d, "add", "--", path]);
                }
                None => {
                    git(&["-C", &d, "rm", "--quiet", "--", path]);
                }
            }
        }
        git(&["-C", &d, "commit", "--quiet", "-m", &format!("change {n}")]);
        made.push(git(&["-C", &d, "rev-parse", "HEAD"]));
    }
    made
}

/// A bare destination whose `pre-receive` hook appends one line per push request it receives.
pub fn bare(lab: &Lab, name: &str) -> PathBuf {
    let path = lab.path(name);
    git(&["init", "--bare", "--quiet", &path.display().to_string()]);
    let log = lab.path(&format!("{name}.arrivals"));
    let hook = path.join("hooks/pre-receive");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nprintf 'request\\n' >> '{}'\ncat >> '{}'\n",
            log.display(),
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    path
}
/// How many push requests reached the destination, counted by its own hook.
pub fn arrivals(lab: &Lab, name: &str) -> usize {
    fs::read_to_string(lab.path(&format!("{name}.arrivals")))
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == "request")
        .count()
}
/// Set refs of a destination directly, as a third party would.
pub fn set_ref(dest: &Path, name: &str, object: &str) {
    git(&[
        &format!("--git-dir={}", dest.display()),
        "update-ref",
        name,
        object,
    ]);
}
pub fn refs(dest: &Path) -> BTreeMap<String, String> {
    git(&[
        &format!("--git-dir={}", dest.display()),
        "for-each-ref",
        "--format=%(refname) %(objectname)",
    ])
    .lines()
    .filter_map(|l| l.split_once(' '))
    .map(|(r, o)| (r.to_owned(), o.to_owned()))
    .collect()
}
/// A complete bundle of `refs` from `repository` (a work or bare repository).
pub fn bundle(lab: &Lab, repository: &Path, refs: &[&str]) -> Vec<u8> {
    let file = lab.path(&format!("bundle-{}", refs.join("-").replace('/', "_")));
    let mut args = vec![
        format!("--git-dir={}", git_dir(repository).display()),
        "bundle".to_owned(),
        "create".to_owned(),
        "--quiet".to_owned(),
        file.display().to_string(),
    ];
    args.extend(refs.iter().map(|r| (*r).to_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git(&args);
    fs::read(file).unwrap()
}
fn git_dir(repository: &Path) -> PathBuf {
    if repository.join(".git").exists() {
        repository.join(".git")
    } else {
        repository.to_path_buf()
    }
}

/// The `gh` stand-in, copied into a directory of its own with its scripted state.
#[derive(Debug)]
pub struct Standin {
    dir: PathBuf,
}
impl Standin {
    pub fn new(lab: &Lab, state: &Value) -> Self {
        let dir = lab.path("gh");
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("gh");
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/release-targets/gh-standin.py"
            ),
            &script,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let s = Self { dir };
        s.set_state(state);
        s
    }
    pub fn program(&self) -> Program {
        let path = self.dir.join("gh");
        Program {
            sha256: sha256_file(&path),
            path,
        }
    }
    pub fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.dir.join("state.json")).unwrap()).unwrap()
    }
    pub fn set_state(&self, state: &Value) {
        fs::write(
            self.dir.join("state.json"),
            serde_json::to_vec_pretty(state).unwrap(),
        )
        .unwrap();
    }
    /// Every request the stand-in received, in order.
    pub fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    /// The dispatches the stand-in received, counted by the stand-in itself.
    pub fn dispatches(&self) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter_map(|c| c.get("dispatch").cloned())
            .collect()
    }
}
