//! Read-only repository discovery and base resolution for the coordinator.
use anyhow::{Context, Result, ensure};
use meteg_runtime::{Rejection, ports::Repository};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Git;

// The daemon may itself have been started in a Git hook. Do not inherit
// GIT_DIR, GIT_WORK_TREE, alternate object directories or config overrides.
fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn query(cmd: &mut Command, args: &[&str]) -> Result<String> {
    let out = cmd.args(args).output().context("cannot run git")?;
    // Avoid including credentials or repository-controlled text from stderr.
    ensure!(out.status.success(), "git {} failed", args[0]);
    let text = String::from_utf8(out.stdout).context("non-UTF-8 Git output")?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

impl Git {
    pub fn common_dir(repo: &Path) -> Result<PathBuf> {
        let path = query(
            git().current_dir(repo.canonicalize()?),
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let canonical = Path::new(&path).canonicalize()?;
        ensure!(canonical.is_dir(), "invalid Git common directory");
        Ok(canonical)
    }

    /// Use the exact local ref that create_run can resolve and check again.
    /// Detached or unborn branches have no valid base to offer.
    pub fn base(dir: &Path) -> Result<(String, String)> {
        let branch = query(
            git().arg("--git-dir").arg(dir),
            &["symbolic-ref", "--quiet", "HEAD"],
        )?;
        let sha = Git.resolve(dir, &branch)?;
        Ok((branch, sha))
    }

    /// Read only the pinned objects; never consult the working tree, a
    /// configured text converter, an external diff driver or a moving ref.
    pub fn diff(dir: &Path, base: &str, head: &str) -> Result<(String, bool)> {
        const MAX: usize = 64 * 1024;
        for sha in [base, head] {
            ensure!(
                matches!(sha.len(), 40 | 64)
                    && sha
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "invalid diff commit"
            );
        }
        let mut child = git()
            .arg("--git-dir")
            .arg(dir)
            .args([
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-color",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                base,
                head,
                "--",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut data = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("piped diff")
            .take(MAX as u64 + 1)
            .read_to_end(&mut data);
        let truncated = data.len() > MAX;
        if truncated || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        read?;
        ensure!(truncated || status.success(), "git diff failed");
        let valid = std::str::from_utf8(&data).map_or_else(|err| err.valid_up_to(), str::len);
        let preview = std::str::from_utf8(&data[..valid])?;
        let end = preview.floor_char_boundary(MAX.min(valid));
        Ok((preview[..end].to_owned(), end < data.len()))
    }
}

impl Repository for Git {
    fn resolve(&self, git_common_dir: &Path, base_ref: &str) -> Result<String> {
        ensure!(base_ref.starts_with("refs/"), Rejection::Invalid);
        query(&mut git(), &["check-ref-format", base_ref]).map_err(|_| Rejection::Invalid)?;
        ensure!(git_common_dir.is_dir(), "invalid Git common directory");
        let repo = || {
            let mut cmd = git();
            cmd.arg("--git-dir").arg(git_common_dir);
            cmd
        };
        // show-ref --verify requires the exact reference. Peel the observed
        // object, never a second read of a possibly moved branch or tag.
        let object = query(&mut repo(), &["show-ref", "--verify", "--hash", base_ref])
            .map_err(|_| Rejection::BaseChanged)?;
        let commit = query(
            &mut repo(),
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{object}^{{commit}}"),
            ],
        )?;
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid Git commit ID"
        );
        Ok(commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn preview_uses_commits_not_worktree_and_limits_output() -> Result<()> {
        let dir = tempdir()?;
        let run = |args: &[&str]| {
            query(
                git().current_dir(dir.path()).args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ]),
                args,
            )
        };
        run(&["init", "-b", "branch"])?;
        let repo = Git::common_dir(dir.path())?;
        assert!(Git::base(&repo).is_err());
        run(&["commit", "--allow-empty", "-m", "initial"])?;
        let (branch, base) = Git::base(&repo)?;
        assert_eq!(branch, "refs/heads/branch");
        let path = dir.path().join("file");
        std::fs::write(&path, "committed\n")?;
        run(&["add", "file"])?;
        run(&["commit", "-m", "change"])?;
        let (_, head) = Git::base(&repo)?;
        std::fs::write(&path, "working tree only\n".repeat(8192))?;
        let (patch, truncated) = Git::diff(&repo, &base, &head)?;
        assert!(!truncated);
        assert!(patch.contains("+committed"));
        assert!(!patch.contains("working tree"));
        run(&["commit", "-am", "large"])?;
        assert!(Git::diff(&repo, &base, &Git::base(&repo)?.1)?.1);
        assert!(Git::diff(&repo, &base, "HEAD").is_err());
        assert!(Git::diff(&repo, &base, &"0".repeat(40)).is_err());
        Ok(())
    }

    #[test]
    fn linked_worktrees_share_an_identity_and_refs_resolve_locally() -> Result<()> {
        let dir = tempdir()?;
        let repo = dir.path().join("sample project");
        let worktree = dir.path().join("linked");
        std::fs::create_dir(&repo)?;
        let run = |args: &[&str]| {
            query(
                git().current_dir(&repo).args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ]),
                args,
            )
        };
        run(&["init", "-b", "main"])?;
        run(&["commit", "--allow-empty", "-m", "one"])?;
        run(&["tag", "-a", "v1", "-m", "first"])?;
        run(&["branch", "refs/heads/ambiguous"])?;
        run(&["worktree", "add", "-b", "later", worktree.to_str().unwrap()])?;
        let expected = run(&["rev-parse", "HEAD"])?;
        let common = Git::common_dir(&worktree)?;
        assert_eq!(common, Git::common_dir(&repo)?);
        assert_eq!(common, repo.join(".git").canonicalize()?);
        assert_eq!(Git.resolve(&common, "refs/heads/main")?, expected);
        assert_eq!(Git.resolve(&common, "refs/tags/v1")?, expected);
        run(&["commit", "--allow-empty", "-m", "two"])?;
        assert_ne!(Git.resolve(&common, "refs/heads/main")?, expected);
        assert_eq!(Git.resolve(&common, "refs/heads/later")?, expected);

        for bad in [
            "main",
            "HEAD",
            "--help",
            "refs/heads/main~",
            "refs/heads/ambiguous",
            &expected,
        ] {
            assert!(Git.resolve(&common, bad).is_err(), "accepted {bad}");
        }
        Ok(())
    }
}
