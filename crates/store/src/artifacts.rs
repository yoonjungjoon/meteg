//! Content-addressed artifact storage. Only sanitized bytes reach the filesystem.
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use meteg_runtime::digest;
use rustix::{
    fs::{AtFlags, Mode, OFlags, fchmod, linkat, mkdirat, open, openat, unlinkat},
    io::Errno,
};
use serde_json::Value;

use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    pub relative_path: String,
    pub digest: String,
    pub bytes: i64,
}

#[derive(Clone)]
pub struct ArtifactStore {
    dir: Arc<File>,
}

impl ArtifactStore {
    /// Keep a handle to the private directory. Never resolve user-controlled
    /// paths or follow symlinks when publishing and retrieving blobs.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        let parent = File::from(open(root.as_ref(), flags, Mode::empty())?);
        match mkdirat(&parent, "artifacts", Mode::RWXU) {
            Ok(()) => parent.sync_all()?,
            Err(Errno::EXIST) => {}
            Err(err) => return Err(err.into()),
        }
        let dir = File::from(openat(&parent, "artifacts", flags, Mode::empty())?);
        fchmod(&dir, Mode::RWXU)?;
        Ok(Self { dir: Arc::new(dir) })
    }

    /// Publish before starting a transaction that refers to this blob.
    pub fn put_json(&self, value: &Value) -> Result<Blob> {
        let mut sanitized = value.clone();
        redact(&mut sanitized);
        let data = serde_json::to_vec(&sanitized)?;
        let hash = digest(&data);
        let name = &hash["sha256:".len()..];
        let tmp = format!(".{}.tmp", Uuid::new_v4());
        let dir = self.dir.as_ref();
        let mut file = File::from(openat(
            dir,
            &tmp,
            OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let published: Result<()> = (|| {
            file.write_all(&data)?;
            fchmod(&file, Mode::RUSR)?;
            file.sync_all()?;
            file.rewind()?;
            let mut written = Vec::new();
            file.read_to_end(&mut written)?;
            ensure!(digest(&written) == hash, "artifact write mismatch");
            // Hard-link publication is atomic and never replaces an existing file.
            match linkat(dir, &tmp, dir, name, AtFlags::empty()) {
                Ok(()) | Err(Errno::EXIST) => Ok(()),
                Err(err) => Err(err.into()),
            }
        })();
        unlinkat(dir, &tmp, AtFlags::empty())?;
        published?;
        dir.sync_all()?;
        let blob = Blob {
            relative_path: format!("artifacts/{name}"),
            digest: hash,
            bytes: i64::try_from(data.len())?,
        };
        self.read(&blob)?;
        Ok(blob)
    }

    pub fn read(&self, blob: &Blob) -> Result<Vec<u8>> {
        let name = blob
            .digest
            .strip_prefix("sha256:")
            .context("invalid digest")?;
        ensure!(
            name.len() == 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && blob.relative_path == format!("artifacts/{name}"),
            "invalid artifact reference"
        );
        let mut file = File::from(openat(
            self.dir.as_ref(),
            name,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() == u64::try_from(blob.bytes)?,
            "invalid artifact length"
        );
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        ensure!(digest(&data) == blob.digest, "artifact digest mismatch");
        Ok(data)
    }
}

/// Field-level defense in depth. Callers must not pass raw provider responses
/// or unfiltered command lines containing credentials in free-form text.
fn redact(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                let key = key.to_ascii_lowercase().replace(['-', '_'], "");
                if key.ends_with("apikey")
                    || key.ends_with("secret")
                    || matches!(
                        key.as_str(),
                        "authorization"
                            | "proxyauthorization"
                            | "password"
                            | "passphrase"
                            | "cookie"
                            | "setcookie"
                            | "providerkey"
                            | "privatekey"
                            | "token"
                            | "sessiontoken"
                            | "accesstoken"
                            | "refreshtoken"
                            | "xmetegsession"
                            | "xcsrftoken"
                            | "csrftoken"
                            | "code"
                            | "accesscode"
                            | "onetimecode"
                    )
                {
                    *item = Value::from("[REDACTED]");
                } else {
                    redact(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    use tempfile::tempdir;

    #[test]
    fn published_blobs_are_private_redacted_and_deduplicated() -> Result<()> {
        let root = tempdir()?;
        let store = ArtifactStore::open(root.path())?;
        let raw = json!({"nested": [
            {"Authorization": "secret1", "Set-Cookie":"secret2", "X-Meteg-Session":"secret3"},
            {"code":"secret4", "OPENAI_API_KEY":"secret5", "csrf_token":"secret6"}
        ], "input_tokens": 12, "body":"조사 결과"});
        let blob = store.put_json(&raw)?;
        assert_eq!(store.put_json(&raw)?, blob);
        let dir = root.path().join("artifacts");
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
        let file = root.path().join(&blob.relative_path);
        assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o400);
        let data = String::from_utf8(store.read(&blob)?)?;
        assert!(!data.contains("secret"));
        assert_eq!(data.matches("[REDACTED]").count(), 6);
        let obj: Value = serde_json::from_str(&data)?;
        assert_eq!(obj["body"], "조사 결과");
        assert_eq!(obj["input_tokens"], 12);
        assert_eq!(data.len() as i64, blob.bytes);
        assert_eq!(blob.digest.len(), 71);
        assert_eq!(blob.digest, digest(data.as_bytes()));
        Ok(())
    }

    #[test]
    fn corruption_and_symlinks_are_not_silently_replaced() -> Result<()> {
        let root = tempdir()?;
        let store = ArtifactStore::open(root.path())?;
        let contents = json!("expected");
        let blob = store.put_json(&contents)?;
        let path = root.path().join(&blob.relative_path);
        let mut forged = blob.clone();
        forged.relative_path = "../outside".to_string();
        assert!(store.read(&forged).is_err());
        fs::remove_file(&path)?;
        let different = b"\"unexpected\"";
        fs::write(&path, different)?;
        assert!(store.read(&blob).is_err());
        fs::write(&path, b"\"tampered\"")?;
        assert!(store.read(&blob).is_err());
        assert!(store.put_json(&contents).is_err());
        assert_eq!(fs::read(&path)?, b"\"tampered\"");
        fs::remove_file(&path)?;
        let target = root.path().join("outside");
        fs::write(&target, serde_json::to_vec(&contents)?)?;
        symlink(&target, &path)?;
        assert!(store.read(&blob).is_err());
        assert!(store.put_json(&contents).is_err());
        let second = tempdir()?;
        symlink(root.path(), second.path().join("artifacts"))?;
        assert!(ArtifactStore::open(second.path()).is_err());
        Ok(())
    }
}
