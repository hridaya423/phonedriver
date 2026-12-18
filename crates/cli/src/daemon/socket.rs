//! The daemon's local socket: a Unix socket under a private directory, or a named pipe on Windows.

use std::io;
use std::path::{Path, PathBuf};

use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::{GenericFilePath, ListenerOptions, ToFsName};

pub use interprocess::local_socket::tokio::{Listener, Stream};

/// `PHONEDRIVER_SOCKET`, else under `PHONEDRIVER_HOME`, else `$XDG_RUNTIME_DIR/phonedriver`, else `~/.phonedriver/run`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("PHONEDRIVER_SOCKET") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        let scope = std::env::var_os("PHONEDRIVER_HOME")
            .map(|h| {
                format!(
                    "-{:x}",
                    h.to_string_lossy()
                        .bytes()
                        .fold(0u64, |a, b| a.wrapping_mul(131).wrapping_add(u64::from(b)))
                )
            })
            .unwrap_or_default();
        PathBuf::from(format!(r"\\.\pipe\phonedriver-{user}{scope}"))
    }
    #[cfg(not(windows))]
    {
        if std::env::var_os("PHONEDRIVER_HOME").is_none()
            && let Some(x) = std::env::var_os("XDG_RUNTIME_DIR")
        {
            return PathBuf::from(x).join("phonedriver").join("daemon.sock");
        }
        fit_sun_path(home().join("run").join("daemon.sock"))
    }
}

/// `sun_path` holds 104 bytes on macOS and 108 on Linux, terminator included.
#[cfg(unix)]
const SUN_PATH_MAX: usize = 100;

/// A socket path that fits `sun_path`: the path itself, else a hash of it in a private directory under `$TMPDIR`
/// (or `/tmp`), so a long `PHONEDRIVER_HOME` works and the client and the daemon still compute the same name.
#[cfg(unix)]
fn fit_sun_path(path: PathBuf) -> PathBuf {
    let tmp = std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let user = std::env::var("USER").unwrap_or_default();
    short_socket_path(path, &tmp, &user)
}

#[cfg(unix)]
fn short_socket_path(path: PathBuf, tmp: &Path, user: &str) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().len() <= SUN_PATH_MAX {
        return path;
    }
    let hash = user
        .bytes()
        .chain(std::iter::once(0))
        .chain(path.as_os_str().as_bytes().iter().copied())
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    let name = format!("phonedriver-{hash:016x}/daemon.sock");
    let candidate = tmp.join(&name);
    if candidate.as_os_str().len() <= SUN_PATH_MAX {
        candidate
    } else {
        PathBuf::from("/tmp").join(name)
    }
}

/// `PHONEDRIVER_HOME`, else `~/.phonedriver`.
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("PHONEDRIVER_HOME") {
        return PathBuf::from(h);
    }
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join(".phonedriver")
}

fn name(path: &Path) -> io::Result<interprocess::local_socket::Name<'_>> {
    path.to_fs_name::<GenericFilePath>()
}

/// Connects to the daemon's socket. On Unix the socket must sit in a folder only this user can use, and the process
/// that answers must run as this user: a socket that fell back to a shared temporary folder could otherwise be
/// another account's listener, and it would be sent every request, typed secrets among them (decision D105).
pub async fn connect(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        private_to_me(dir)?;
    }
    let stream = Stream::connect(name(path)?).await?;
    #[cfg(unix)]
    {
        let peer = stream.peer_creds()?.euid();
        if peer != Some(euid()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the process at {} runs as another user ({peer:?}), not this one",
                    path.display()
                ),
            ));
        }
    }
    Ok(stream)
}

#[cfg(unix)]
fn euid() -> u32 {
    #[allow(unsafe_code)]
    unsafe {
        libc::geteuid()
    }
}

#[cfg(unix)]
fn private_to_me(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(dir)?;
    if meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a folder only this user can use (owner {}, mode {:o}); the daemon's socket must be in one with mode 0700",
                dir.display(),
                meta.uid(),
                meta.mode() & 0o777
            ),
        ));
    }
    Ok(())
}

/// Binds the socket. A leftover file from a dead daemon is replaced; a live daemon is an error. On Unix the check and
/// the bind run under a lock on `daemon.lock` beside the socket, so of two daemons that start on one leftover file
/// one binds and the other finds it listening (decision D1283). A named pipe leaves no file behind and its first
/// instance is exclusive, so Windows needs no lock.
pub async fn listen(path: &Path) -> io::Result<Listener> {
    #[cfg(unix)]
    let _lock = {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let lock = std::fs::File::create(path.with_extension("lock"))?;
        lock.lock()?;
        if path.exists() {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "a phonedriver daemon is already listening",
                ));
            }
            std::fs::remove_file(path)?;
        }
        lock
    };
    let listener = ListenerOptions::new().name(name(path)?).create_tokio()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn of_two_daemons_that_start_on_one_leftover_socket_one_listens_and_the_other_is_told() {
        for round in 0..20 {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("run").join("daemon.sock");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
            let starts: Vec<_> = (0..2)
                .map(|_| {
                    let (path, gate) = (path.clone(), gate.clone());
                    std::thread::spawn(move || {
                        let rt = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .unwrap();
                        gate.wait();
                        (rt.block_on(listen(&path)), rt)
                    })
                })
                .collect();
            let bound: Vec<_> = starts.into_iter().map(|t| t.join().unwrap()).collect();
            let listening = bound.iter().filter(|(b, _)| b.is_ok()).count();
            assert_eq!(listening, 1, "round {round}: {listening} daemons bound");
            let refused = bound.iter().find_map(|(b, _)| b.as_ref().err()).unwrap();
            assert_eq!(
                refused.kind(),
                io::ErrorKind::AddrInUse,
                "round {round}: {refused}"
            );
            std::os::unix::net::UnixStream::connect(&path)
                .unwrap_or_else(|e| panic!("round {round}: nothing answers: {e}"));
        }
    }

    #[tokio::test]
    async fn a_client_does_not_connect_through_a_folder_another_account_could_write_in() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("run").join("daemon.sock");
        let listener = listen(&path).await.unwrap();
        let accept = tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        connect(&path).await.unwrap();
        let run = path.parent().unwrap();
        std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o777)).unwrap();
        let refused = connect(&path).await.err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert!(refused.to_string().contains("0700"), "{refused}");
        accept.abort();
    }
}
