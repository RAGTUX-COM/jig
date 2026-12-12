//! Opening the UI in a browser without putting the token on a command line.
//!
//! A command line can be read by other local users (`/proc/<pid>/cmdline`)
//! for as long as the launcher, or a browser it starts, is alive. Like
//! Jupyter, we instead write a small redirect page to a file only the user
//! can read and open that file. The page forwards to the tokenised URL,
//! whose script then moves the token out of the address bar.
//!
//! The file lives in a private directory: `$XDG_RUNTIME_DIR/jig` when that
//! is usable, otherwise a freshly created directory in the temporary
//! directory. Directories are mode 0700 and the file 0600, created
//! exclusively. It is removed shortly after the browser first presents the
//! token, after two minutes at the latest, and at shutdown.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Removal delay once the browser has used the token.
const AFTER_USE: Duration = Duration::from_secs(3);
/// Removal delay if the browser never shows up.
const AT_MOST: Duration = Duration::from_secs(120);

/// A redirect file; removed (with its directory, if we created that just
/// for it) when dropped or on [`LaunchFile::remove`].
#[derive(Debug)]
pub(crate) struct LaunchFile {
    pub path: PathBuf,
    /// A directory created only for this file.
    fresh_dir: Option<PathBuf>,
}

impl LaunchFile {
    /// Write the redirect page for `url` into a private directory.
    pub fn create(url: &str) -> io::Result<LaunchFile> {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
            let dir = runtime.join("jig");
            if create_private_dir(&dir).is_ok()
                && let Ok(file) = write_in(&dir, url, None)
            {
                return Ok(file);
            }
        }
        let mut last = io::Error::other("could not create a private directory");
        for _ in 0..8 {
            let dir = std::env::temp_dir().join(format!("jig-ui-{}", &crate::generate_token()?[..16]));
            match create_private_dir_new(&dir) {
                Ok(()) => return write_in(&dir, url, Some(dir.clone())),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    pub fn remove(&self) {
        let _ = fs::remove_file(&self.path);
        if let Some(dir) = &self.fresh_dir {
            let _ = fs::remove_dir(dir);
        }
    }
}

impl Drop for LaunchFile {
    fn drop(&mut self) {
        self.remove();
    }
}

/// The redirect page. No external resources; it is opened as a local file,
/// so the server's CSP does not apply to it.
pub(crate) fn redirect_page(url: &str) -> String {
    let url = url
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <meta http-equiv=\"refresh\" content=\"0;url={url}\"><title>jig</title></head>\n\
         <body><p>Opening the jig web UI. If nothing happens, <a href=\"{url}\">follow this link</a>.</p></body></html>\n"
    )
}

#[cfg(unix)]
fn create_private_dir_new(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir_new(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().create(dir)
}

/// Create `dir` (0700) unless it exists; [`write_in`] checks it is private.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    match create_private_dir_new(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Create the file exclusively (0600) in `dir` and check that `dir` is a
/// real directory, owned by us (the file's owner) and closed to others.
fn write_in(dir: &Path, url: &str, fresh_dir: Option<PathBuf>) -> io::Result<LaunchFile> {
    let name = format!("open-{}.html", &crate::generate_token()?[..16]);
    let path = dir.join(name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    // From here on the guard cleans up on any error.
    let launch = LaunchFile { path, fresh_dir };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let d = fs::symlink_metadata(dir)?;
        let f = file.metadata()?;
        if !d.is_dir() || d.uid() != f.uid() || d.mode() & 0o077 != 0 || f.mode() & 0o077 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "directory is not private"));
        }
    }
    file.write_all(redirect_page(url).as_bytes())?;
    file.sync_all()?;
    Ok(launch)
}

/// Write the redirect file, open it in the default browser and schedule
/// its removal. Best effort: on failure the printed URL still works. The
/// returned guard removes the file when dropped (at shutdown).
pub(crate) fn open_browser(url: &str, mut authenticated: watch::Receiver<bool>) -> Option<Arc<LaunchFile>> {
    let file = match LaunchFile::create(url) {
        Ok(f) => Arc::new(f),
        Err(e) => {
            crate::say(&format!("jig: not opening a browser ({e}); open the URL above"));
            return None;
        }
    };
    if !spawn_opener(&file.path) {
        crate::say("jig: could not open a browser; open the URL above");
        return Some(file);
    }
    let cleanup = file.clone();
    tokio::spawn(async move {
        let used = async {
            if authenticated.wait_for(|used| *used).await.is_ok() {
                tokio::time::sleep(AFTER_USE).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = used => {}
            _ = tokio::time::sleep(AT_MOST) => {}
        }
        cleanup.remove();
    });
    Some(file)
}

fn spawn_opener(path: &Path) -> bool {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            // Reap it so it does not linger as a zombie.
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_escapes_and_redirects() {
        let page = redirect_page("http://127.0.0.1:1/#token=ab\"<x>&");
        assert!(page.contains("content=\"0;url=http://127.0.0.1:1/#token=ab&quot;&lt;x&gt;&amp;\""));
        assert!(page.contains("no-referrer"));
        assert!(!page.contains("<script") && !page.contains("https:"));
    }

    #[cfg(unix)]
    #[test]
    fn file_is_private_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let url = "http://127.0.0.1:9/#token=0123";
        let f = LaunchFile::create(url).unwrap();
        let text = fs::read_to_string(&f.path).unwrap();
        assert!(text.contains(url));
        assert_eq!(fs::metadata(&f.path).unwrap().permissions().mode() & 0o777, 0o600);
        let dir = f.path.parent().unwrap().to_path_buf();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
        let fresh = f.fresh_dir.is_some();
        let path = f.path.clone();
        drop(f);
        assert!(!path.exists());
        assert_eq!(dir.exists(), !fresh, "a directory made for the file goes with it");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_shared_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("jig-launch-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let err = write_in(&dir, "http://x/", None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the file is not left behind");
        fs::remove_dir(&dir).unwrap();
    }
}
