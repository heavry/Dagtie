//! Offline Git operations in a trusted repository. Never checks out the caller's branch.
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub type Result<T> = std::result::Result<T, &'static str>;

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !name.starts_with('-')
}
pub fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("/usr/bin/git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "--literal-pathspecs",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "user.name=Offline Agent",
            "-c",
            "user.email=offline@example.invalid",
            "-c",
            "rerere.enabled=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "cannot start git")?;
    if !out.status.success() {
        return Err("git operation failed");
    }
    String::from_utf8(out.stdout).map_err(|_| "expected UTF-8 git output")
}

fn dir(path: &Path, create: bool) -> Result<()> {
    if create {
        DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|_| "directory exists or cannot be created")?;
    }
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err("expected real directory");
    }
    Ok(())
}
fn head(path: &Path) -> Result<String> {
    let sha = git(path, &["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim()
        .to_owned();
    if !oid(&sha) {
        return Err("invalid git head");
    }
    Ok(sha)
}

pub struct Repo {
    root: PathBuf,
    name: String,
    pub storage: PathBuf,
}

pub struct Tree {
    pub path: PathBuf,
    pub branch: String,
}

impl Repo {
    pub fn open(root: &Path, name: &str, create: bool) -> Result<Self> {
        if !valid_name(name) {
            return Err("use a lowercase run name with digits, underscores or hyphens");
        }
        let root = root
            .canonicalize()
            .map_err(|_| "expected repository root")?;
        dir(&root.join(".git"), false)?;
        if Path::new(git(&root, &["rev-parse", "--show-toplevel"])?.trim_end()) != root {
            return Err("run from repository root");
        }
        head(&root)?;
        let base = root.join(".git/agent-team");
        dir(
            &base,
            create && !base.try_exists().map_err(|_| "cannot inspect storage")?,
        )?;
        let storage = base.join(name);
        dir(&storage, create)?;
        Ok(Self {
            root,
            name: name.to_owned(),
            storage,
        })
    }

    pub fn base(&self) -> Result<String> {
        head(&self.root)
    }
    pub fn tree(&self, label: &str) -> Result<Tree> {
        if !valid_name(label) {
            return Err("invalid tree label");
        }
        Ok(Tree {
            path: self.storage.join(label),
            branch: format!("agent/{}/{label}", self.name),
        })
    }

    pub fn add(&self, label: &str, base: &str) -> Result<Tree> {
        let tree = self.tree(label)?;
        if !oid(base) || fs::symlink_metadata(&tree.path).is_ok() {
            return Err("invalid base or occupied tree");
        }
        git(
            &self.root,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &tree.branch,
                tree.path.to_str().ok_or("non UTF-8 path")?,
                base,
            ],
        )?;
        tree.verify(base)?;
        Ok(tree)
    }

    pub fn diff(&self, from: &str, to: &str) -> Result<String> {
        if !oid(from) || !oid(to) {
            return Err("invalid revision");
        }
        git(
            &self.root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                from,
                to,
                "--",
            ],
        )
    }
}

impl Tree {
    pub fn head(&self) -> Result<String> {
        head(&self.path)
    }
    pub fn verify(&self, expected: &str) -> Result<()> {
        dir(&self.path, false)?;
        if self.head()? != expected
            || git(&self.path, &["symbolic-ref", "--short", "HEAD"])?.trim() != self.branch
            || !git(
                &self.path,
                &["status", "--porcelain", "--untracked-files=all"],
            )?
            .is_empty()
        {
            return Err("worktree changed, review before continuing");
        }
        Ok(())
    }

    /// False preserves the unmerged index and conflict markers for inspection.
    pub fn merge(&self, commit: &str) -> Result<bool> {
        if !oid(commit) {
            return Err("invalid merge target");
        }
        self.verify(&self.head()?)?;
        match git(
            &self.path,
            &[
                "merge",
                "--no-edit",
                "--no-ff",
                "--no-gpg-sign",
                "--no-autostash",
                "--no-overwrite-ignore",
                commit,
            ],
        ) {
            Ok(_) => Ok(true),
            Err(_) if !self.conflicts()?.is_empty() => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn conflicts(&self) -> Result<Vec<String>> {
        Ok(git(
            &self.path,
            &["diff", "--name-only", "--diff-filter=U", "-z"],
        )?
        .split_terminator('\0')
        .map(str::to_owned)
        .collect())
    }

    pub fn create(&self, file: &str, text: &str) -> Result<String> {
        if !crate::tools::leaf(file) || text.len() > 65536 {
            return Err("invalid task output");
        }
        self.verify(&self.head()?)?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path.join(file))
            .map_err(|_| "output already exists or is inaccessible")?;
        f.write_all(text.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|_| "cannot write output")?;
        git(&self.path, &["add", "--", file])?;
        git(
            &self.path,
            &["commit", "--quiet", "-m", "Agent task output", "--", file],
        )?;
        let sha = self.head()?;
        self.verify(&sha)?;
        Ok(sha)
    }
}

impl Tree {
    pub fn verify_output(&self, parent: &str, file: &str, expected: &str) -> Result<()> {
        if !oid(parent)
            || !crate::tools::leaf(file)
            || git(&self.path, &["show", "-s", "--format=%P", "HEAD"])?.trim() != parent
            || git(
                &self.path,
                &["diff", "--name-only", "-z", parent, "HEAD", "--"],
            )? != format!("{file}\0")
            || !fs::symlink_metadata(self.path.join(file))
                .is_ok_and(|m| m.is_file() && m.len() <= 65536)
            || fs::read_to_string(self.path.join(file)).map_err(|_| "missing output")? != expected
        {
            return Err("ambiguous interrupted commit, inspect worktree");
        }
        Ok(())
    }
}

impl Tree {
    pub fn committed_text(&self, file: &str) -> Result<String> {
        if !crate::tools::leaf(file) {
            return Err("invalid file");
        }
        git(&self.path, &["show", &format!("HEAD:{file}")])
    }
    pub fn pending_diff(&self) -> Result<String> {
        git(
            &self.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "HEAD",
                "--",
            ],
        )
    }
}

pub fn content_id(dir: &Path, bytes: &[u8]) -> Result<String> {
    let mut child = Command::new("/usr/bin/git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["hash-object", "--stdin", "--no-filters"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "cannot hash content")?;
    let sent = child
        .stdin
        .take()
        .ok_or("cannot hash content")?
        .write_all(bytes);
    let out = child
        .wait_with_output()
        .map_err(|_| "cannot hash content")?;
    if sent.is_err() || !out.status.success() {
        return Err("cannot hash content");
    }
    let s = String::from_utf8(out.stdout).map_err(|_| "invalid content id")?;
    let s = s.trim();
    if !oid(s) {
        return Err("invalid content id");
    }
    Ok(s.to_owned())
}

#[cfg(feature = "acp")]
impl Tree {
    pub fn branch_head(&self) -> Result<String> {
        dir(&self.path, false)?;
        if git(&self.path, &["symbolic-ref", "--short", "HEAD"])?.trim() != self.branch {
            return Err("worktree branch changed; inspect manually");
        }
        self.head()
    }
}

pub fn project_base(root: &Path) -> Result<(PathBuf, String)> {
    let root = root.canonicalize().map_err(|_| "expected project root")?;
    dir(&root.join(".git"), false)?;
    if Path::new(git(&root, &["rev-parse", "--show-toplevel"])?.trim_end()) != root {
        return Err("run from repository root");
    }
    let base = head(&root)?;
    Ok((root, base))
}

#[cfg(all(feature = "acp", feature = "http"))]
#[derive(Debug, serde::Serialize)]
pub struct GitInspection {
    pub head: String,
    pub tracked_changes: usize,
    pub untracked_files: usize,
    pub diff_check_passed: bool,
}

#[cfg(all(feature = "acp", feature = "http"))]
impl Tree {
    pub fn inspect_diff(&self, base: &str) -> Result<GitInspection> {
        if !oid(base) {
            return Err("invalid review base");
        }
        let head = self.branch_head()?;
        git(&self.path, &["merge-base", "--is-ancestor", base, &head])?;
        let tracked = git(
            &self.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--name-only",
                "-z",
                base,
                "--",
            ],
        )?;
        let untracked = git(
            &self.path,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        let diff_check_passed = git(
            &self.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--check",
                base,
                "--",
            ],
        )
        .is_ok();
        Ok(GitInspection {
            head,
            tracked_changes: tracked.split_terminator('\0').count(),
            untracked_files: untracked.split_terminator('\0').count(),
            diff_check_passed,
        })
    }
}
