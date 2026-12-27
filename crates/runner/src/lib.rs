//! Read-only repository discovery and base resolution for the coordinator.
use anyhow::{Context, Result, ensure};
use meteg_runtime::ports::Repository;
use std::{
    path::{Path, PathBuf},
    process::Command,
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
}

impl Repository for Git {
    fn resolve(&self, git_common_dir: &Path, base_ref: &str) -> Result<String> {
        ensure!(base_ref.starts_with("refs/"), "expected a full Git ref");
        query(&mut git(), &["check-ref-format", base_ref])?;
        ensure!(git_common_dir.is_dir(), "invalid Git common directory");
        let repo = || {
            let mut cmd = git();
            cmd.arg("--git-dir").arg(git_common_dir);
            cmd
        };
        // show-ref --verify requires the exact reference. Peel the observed
        // object, never a second read of a possibly moved branch or tag.
        let object = query(&mut repo(), &["show-ref", "--verify", "--hash", base_ref])?;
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
