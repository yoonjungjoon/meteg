//! Process-level tests: the Rust file lock is shared with other processes,
//! not merely with other threads in the current test.
use rusqlite::{Connection, OpenFlags};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn command(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_metegd"));
    cmd.arg("--state-dir").arg(dir);
    cmd
}

struct Process(Child);

impl Process {
    fn start(dir: &Path) -> Self {
        Self(command(dir).stdout(Stdio::null()).spawn().unwrap())
    }

    fn ready(&mut self, dir: &Path) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            assert_eq!(self.0.try_wait().unwrap(), None, "daemon exited early");
            if let Ok(bytes) = fs::read(dir.join("daemon.json")) {
                let info: Value = serde_json::from_slice(&bytes).unwrap();
                if info["pid"] == self.0.id() {
                    return info;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("daemon readiness timeout")
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("daemon did not exit")
    }

    fn stop(&mut self) {
        let pid = Pid::from_raw(self.0.id() as i32).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(self.wait().success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// A broken lock must fail the test instead of leaving a second server
// blocking an unbounded Command::output() call.
fn invoke(cmd: &mut Command) -> Output {
    let mut child = Process(
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let status = child.wait();
    let stdout = std::io::read_to_string(child.0.stdout.take().unwrap()).unwrap();
    let stderr = std::io::read_to_string(child.0.stderr.take().unwrap()).unwrap();
    Output {
        status,
        stdout: stdout.into_bytes(),
        stderr: stderr.into_bytes(),
    }
}

fn db(dir: &Path) -> Connection {
    Connection::open_with_flags(dir.join("meteg.sqlite3"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
}

fn epoch_count(dir: &Path) -> i64 {
    db(dir)
        .query_row("SELECT count(*) FROM daemon_epochs", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn concurrent_start_only_publishes_one_owner_and_shutdown_closes_epoch() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("state");
    let mut one = Process::start(&dir);
    let mut two = Process::start(&dir);
    let deadline = Instant::now() + Duration::from_secs(10);
    let (owner, other) = loop {
        if one.0.try_wait().unwrap().is_some() {
            break (&mut two, &mut one);
        }
        if two.0.try_wait().unwrap().is_some() {
            break (&mut one, &mut two);
        }
        assert!(Instant::now() < deadline, "two daemons remained active");
        thread::sleep(Duration::from_millis(10));
    };
    assert!(other.wait().success());
    let info = owner.ready(&dir);
    assert_eq!(info["protocol"], 1);
    assert_eq!(info["address"], json!(dir.join("daemon.sock")));
    for name in ["", "daemon.lock", "daemon.json", "daemon.sock"] {
        let mode = dir.join(name).metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "public access to {name}");
    }
    for op in ["serve", "status"] {
        let output = invoke(command(&dir).arg(op));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            info
        );
    }
    assert_eq!(epoch_count(&dir), 1);
    owner.stop();
    assert!(!dir.join("daemon.sock").exists());
    assert!(!dir.join("daemon.json").exists());
    let epoch = info["epoch_id"].as_str().unwrap();
    let stopped: i64 = db(&dir)
        .query_row(
            "SELECT stopped_ms FROM daemon_epochs WHERE epoch_id=?1",
            [epoch],
            |r| r.get(0),
        )
        .unwrap();
    assert!(stopped > 0);
}

#[test]
fn discovery_is_untrusted_and_incompatible_metadata_never_bypasses_live_lock() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("state");
    let mut owner = Process::start(&dir);
    let info = owner.ready(&dir);
    for (field, bad, expected) in [
        ("protocol", json!(99), "incompatible daemon protocol"),
        ("pid", json!(1), "unexpected daemon owner"),
        ("epoch_id", json!("wrong"), "handshake"),
        (
            "address",
            json!("/tmp/foreign.sock"),
            "unexpected daemon address",
        ),
    ] {
        let mut invalid = info.clone();
        invalid[field] = bad;
        fs::write(dir.join("daemon.json"), invalid.to_string()).unwrap();
        let output = invoke(&mut command(&dir));
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{output:?}"
        );
    }
    assert_eq!(epoch_count(&dir), 1);
    owner.stop();
}

#[test]
fn stale_files_after_sigkill_cannot_claim_readiness_or_prevent_restart() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("state");
    let mut daemon = Process::start(&dir);
    let before = daemon.ready(&dir);
    daemon.0.kill().unwrap();
    assert!(!daemon.wait().success());
    assert!(dir.join("daemon.json").exists());
    assert!(!invoke(command(&dir).arg("status")).status.success());
    let mut next = Process::start(&dir);
    let after = next.ready(&dir);
    assert_ne!(before["epoch_id"], after["epoch_id"]);
    assert_eq!(epoch_count(&dir), 2);
    let mut active = db(&dir)
        .prepare("SELECT epoch_id FROM daemon_epochs WHERE stopped_ms IS NULL")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active.pop().unwrap(), after["epoch_id"]);
    assert!(invoke(command(&dir).arg("status")).status.success());
    next.stop();
}

#[test]
fn refuses_unsafe_state_paths_and_incompatible_database_without_advertising() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("private");
    let alias = temp.path().join("alias");
    assert!(!invoke(command(&dir).arg("status")).status.success());
    assert!(!dir.exists());
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!invoke(&mut command(&dir)).status.success());
    assert!(!dir.join("daemon.lock").exists());

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&dir, &alias).unwrap();
    assert!(!invoke(&mut command(&alias)).status.success());
    let sample = temp.path().join("unrelated");
    fs::write(&sample, "original").unwrap();
    for name in ["daemon.lock", "meteg.sqlite3"] {
        symlink(&sample, dir.join(name)).unwrap();
        assert!(!invoke(&mut command(&dir)).status.success());
        fs::remove_file(dir.join(name)).unwrap();
        assert_eq!(fs::read_to_string(&sample).unwrap(), "original");
    }

    Connection::open(dir.join("meteg.sqlite3"))
        .unwrap()
        .execute_batch("PRAGMA user_version=999")
        .unwrap();
    assert!(!invoke(&mut command(&dir)).status.success());
    assert!(!dir.join("daemon.json").exists());
    assert!(!dir.join("daemon.sock").exists());
    let file = File::open(dir.join("daemon.lock")).unwrap();
    file.try_lock().unwrap();
}

#[test]
fn broker_startup_validates_loopback_and_drains_before_shutdown() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("private");
    for args in [
        ["--mock-url", "https://example.invalid", "--target", "8"],
        ["--mock-url", "http://127.0.0.1:9/", "--target", "17"],
    ] {
        let result = invoke(command(&dir).args(args));
        assert!(!result.status.success());
        assert!(!dir.join("daemon.json").exists());
    }
    // Starting a configured broker must not send any requests by itself.
    let mut process = Process(
        command(&dir)
            .args([
                "serve",
                "--mock-url",
                "http://127.0.0.1:9/",
                "--target",
                "8",
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    process.ready(&dir);
    assert!(invoke(command(&dir).arg("status")).status.success());
    process.stop();
    let db =
        Connection::open_with_flags(dir.join("meteg.sqlite3"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    assert_eq!(db.query_row("SELECT (SELECT count(*) FROM daemon_epochs WHERE stopped_ms IS NULL) + (SELECT count(*) FROM calls)",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}
