use anyhow::{Context, Result, ensure};
use rustix::{
    fs::OFlags,
    net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt::socket_peercred},
    process::geteuid,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const PROTOCOL: u32 = 1;
const TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: u64 = 4096;

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct Info {
    protocol: u32,
    pid: u32,
    epoch_id: String,
    address: PathBuf,
}

impl Info {
    pub fn print(&self) -> io::Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", serde_json::to_string(self)?)?;
        out.flush()
    }
}

pub struct StateDir(PathBuf);

impl StateDir {
    pub fn open(path: &Path, create: bool) -> Result<Self> {
        let path = std::path::absolute(path)?;
        for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if create && !dir.try_exists()? {
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
            }
            ensure!(
                dir.symlink_metadata()?.is_dir(),
                "not a real directory: {}",
                dir.display()
            );
        }
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0,
            "state directory must be private (owner only, mode 0700)"
        );
        Ok(Self(path.canonicalize()?))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    fn socket(&self) -> PathBuf {
        self.0.join("daemon.sock")
    }

    fn login_socket(&self) -> PathBuf {
        self.0.join("open.sock")
    }

    pub fn open_url(&self) -> Result<String> {
        let owner = self.probe()?;
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        net::connect(&fd, &SocketAddrUnix::new(self.login_socket())?).map_err(io::Error::from)?;
        let stream = UnixStream::from(fd);
        let peer = socket_peercred(&stream)?;
        ensure!(
            peer.uid == geteuid() && peer.pid.as_raw_pid() as u32 == owner.pid,
            "untrusted launcher endpoint"
        );
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        let (port, code): (u16, String) = serde_json::from_reader(stream.take(MAX_MESSAGE))?;
        ensure!(
            port > 0 && code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid launch response"
        );
        Ok(format!("http://127.0.0.1:{port}/#code={code}"))
    }

    fn discovery(&self) -> PathBuf {
        self.0.join("daemon.json")
    }

    pub fn db_path(&self) -> Result<PathBuf> {
        for name in [
            "meteg.sqlite3",
            "meteg.sqlite3-shm",
            "meteg.sqlite3-wal",
            "meteg.sqlite3-journal",
        ] {
            let file = self.0.join(name);
            match file.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(meta) => ensure!(owned_file(&meta), "unsafe database file: {name}"),
            }
        }
        Ok(self.0.join("meteg.sqlite3"))
    }

    pub fn try_lock(&self) -> Result<Option<File>> {
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(self.0.join("daemon.lock"))?;
        ensure!(owned_file(&lock.metadata()?), "unsafe daemon lock");
        match lock.try_lock() {
            Ok(()) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => Err(err.into()),
        }
    }

    // Only called by the OS lock holder. The lock file itself is never unlinked.
    pub fn clean_stale(&self) -> Result<()> {
        for (path, socket) in [
            (self.discovery(), false),
            (self.socket(), true),
            (self.login_socket(), true),
        ] {
            let meta = match path.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let expected = if socket {
                meta.file_type().is_socket()
            } else {
                meta.is_file()
            };
            ensure!(
                expected && meta.uid() == geteuid().as_raw(),
                "unexpected file: {}",
                path.display()
            );
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub fn wait_for_owner(&self) -> Result<Info> {
        let until = Instant::now() + TIMEOUT;
        loop {
            match self.probe() {
                Ok(info) => return Ok(info),
                Err(err) => {
                    // An owner may still be recovering. Never retry by taking over its lock.
                    let transient = err.downcast_ref::<io::Error>().is_some_and(|e| {
                        matches!(
                            e.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::WouldBlock
                        )
                    });
                    if !transient || Instant::now() >= until {
                        return Err(err.context(
                            "another daemon holds the lock but is not ready or incompatible",
                        ));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    pub fn probe(&self) -> Result<Info> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(self.discovery())
            .context("unable to read daemon discovery")?;
        let meta = file.metadata()?;
        ensure!(
            owned_file(&meta) && meta.len() <= MAX_MESSAGE,
            "unsafe daemon discovery"
        );
        let expected: Info = serde_json::from_reader(BufReader::new(file.take(MAX_MESSAGE)))?;
        ensure!(
            expected.protocol == PROTOCOL,
            "incompatible daemon protocol"
        );
        ensure!(
            expected.address == self.socket(),
            "unexpected daemon address"
        );

        // A full listen queue must not leave a launcher stuck in connect().
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        net::connect(&fd, &SocketAddrUnix::new(&expected.address)?).map_err(io::Error::from)?;
        let stream = UnixStream::from(fd);
        let peer = socket_peercred(&stream)?;
        ensure!(
            peer.uid == geteuid() && peer.pid.as_raw_pid() as u32 == expected.pid,
            "unexpected daemon owner"
        );
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        let actual: Info = serde_json::from_reader(BufReader::new(stream.take(MAX_MESSAGE)))?;
        ensure!(
            expected == actual,
            "daemon handshake did not match discovery"
        );
        Ok(actual)
    }
}

fn owned_file(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.nlink() == 1 && meta.uid() == geteuid().as_raw()
}

pub struct Endpoint<'a> {
    dir: &'a StateDir,
    listener: UnixListener,
    login: UnixListener,
    info: Info,
    message: Vec<u8>,
}

impl<'a> Endpoint<'a> {
    pub fn publish(dir: &'a StateDir, epoch_id: &str) -> Result<Self> {
        let info = Info {
            protocol: PROTOCOL,
            pid: process::id(),
            epoch_id: epoch_id.to_owned(),
            address: dir.socket(),
        };
        let message = serde_json::to_vec(&info)?;
        let listener = UnixListener::bind(&info.address)?;
        let login = UnixListener::bind(dir.login_socket())?;
        let endpoint = Self {
            login,
            dir,
            listener,
            info,
            message,
        };
        fs::set_permissions(dir.socket(), fs::Permissions::from_mode(0o600))?;
        endpoint.listener.set_nonblocking(true)?;
        fs::set_permissions(dir.login_socket(), fs::Permissions::from_mode(0o600))?;
        endpoint.login.set_nonblocking(true)?;
        let mut temp = NamedTempFile::new_in(&dir.0)?;
        temp.write_all(&endpoint.message)?;
        temp.as_file().sync_all()?;
        temp.persist(dir.discovery())?;
        File::open(dir.path())?.sync_all()?;
        Ok(endpoint)
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    pub fn announce(&self, port: u16, sessions: &meteg_api::auth::Sessions) -> Result<bool> {
        match self.login.accept() {
            Ok((mut stream, _)) => {
                if socket_peercred(&stream).is_ok_and(|p| p.uid == geteuid())
                    && stream.set_nonblocking(true).is_ok()
                {
                    let code = sessions.issue(meteg_api::auth::Access::local());
                    let _ = stream.write_all(&serde_json::to_vec(&(port, code))?);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.into()),
        }

        match self.listener.accept() {
            Ok((mut stream, _)) => {
                if socket_peercred(&stream).is_ok_and(|p| p.uid == geteuid())
                    && stream.set_nonblocking(true).is_ok()
                {
                    // Discovery is a small, one-way hello. A disconnected client
                    // cannot stop the daemon or defer maintenance.
                    let _ = stream.write_all(&self.message);
                }
                Ok(true)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Endpoint<'_> {
    fn drop(&mut self) {
        let _ = self.dir.clean_stale();
    }
}

pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".local/state")))
        .map(|p| p.join("meteg"))
}
