//! Keep claim credentials separate from the login config. Logging out, logging in
//! and switching organizations must not destroy an unclaimed guest URL.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

// The server permits at most 30 minutes. Only prune this CLI's own files,
// with a margin for clock skew. The API remains authoritative for expiry.
const MAX_CLAIM_AGE: Duration = Duration::from_secs(31 * 60);

pub(super) fn path(id: &str) -> Result<PathBuf> {
    let base = crate::api::default_base_url()?;
    let key = Sha256::digest(format!("{}\0{id}", base.trim_end_matches('/')));
    Ok(crate::config::Config::config_path()?
        .with_file_name("guest-claims")
        .join(format!("{key:x}.claim")))
}

fn prune_expired(dir: &Path, now: SystemTime) {
    let Ok(files) = fs::read_dir(dir) else { return };
    for file in files.flatten() {
        let path = file.path();
        if path.extension().is_none_or(|ext| ext != "claim")
            || !path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_file()
            && metadata
                .modified()
                .ok()
                .and_then(|time| now.duration_since(time).ok())
                .is_some_and(|age| age > MAX_CLAIM_AGE)
        {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) fn save(path: &Path, token: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
        ensure!(
            fs::symlink_metadata(parent)?.is_dir(),
            "Expected a guest claim directory"
        );
        prune_expired(parent, SystemTime::now());
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .context("Could not save this guest claim in your CLI configuration directory")?;
    if let Err(error) = file
        .write_all(token.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn read_token(input: impl BufRead) -> Result<String> {
    let mut line = String::new();
    input.take(4097).read_line(&mut line)?;
    ensure!(
        line.len() <= 4096 && !line.trim().is_empty(),
        "Expected a claim token"
    );
    Ok(line.trim().to_owned())
}

pub(super) fn load(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).context(
        "No saved claim for this route. Use --token - to read the claim token from stdin.",
    )?;
    ensure!(
        metadata.file_type().is_file(),
        "Expected a regular claim file"
    );
    let file = fs::File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let opened = file.metadata()?;
        ensure!(
            metadata.ino() == opened.ino() && metadata.dev() == opened.dev(),
            "Guest claim file changed while opening"
        );
        ensure!(
            opened.permissions().mode() & 0o077 == 0,
            "Claim file must be private"
        );
    }
    read_token(std::io::BufReader::new(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_claim_cleanup_is_narrow() {
        let home = tempfile::tempdir().unwrap();
        let claim = home.path().join(format!("{}.claim", "a".repeat(64)));
        let unrelated = home.path().join("notes.claim");
        fs::write(&unrelated, "keep").unwrap();
        save(&claim, "hkac_token").unwrap();
        prune_expired(home.path(), SystemTime::now());
        assert!(claim.exists());
        prune_expired(
            home.path(),
            SystemTime::now() + MAX_CLAIM_AGE + Duration::from_secs(1),
        );
        assert!(!claim.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn guest_claim_is_private_and_never_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("guest.claim");
        save(&path, "hkac_example").unwrap();
        assert!(save(&path, "another").is_err());
        assert_eq!(load(&path).unwrap(), "hkac_example");
        assert_eq!(read_token(&b"hkac_stdin\r\n"[..]).unwrap(), "hkac_stdin");
        assert!(read_token(&b"\n"[..]).is_err());
        assert!(read_token(vec![b'x'; 4097].as_slice()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(load(&path).is_err());
        }
    }
}
