//! Moves a file to the trash of the desktop, with `gio`. Never deletes anything for good.

use crate::web::Group;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Trash {
    /// Instead of PATH. Without it the unit tests find no program, so they never touch the real trash.
    pub path: Option<OsString>,
}

impl Trash {
    /// Err: the file is still there, or nobody knows where it went.
    pub fn put(&self, file: &Path) -> Result<(), String> {
        #[cfg(windows)]
        if self.path.is_none() && !cfg!(test) {
            let escaped = file.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile('{escaped}', 'OnlyErrorDialogs', 'SendToRecycleBin')"
            );
            let ok = Command::new("powershell").args(["-NoProfile", "-Command", &script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
            let gone = file.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            return if ok && gone { Ok(()) } else { Err("the recycle bin did not take it".into()) };
        }
        let path = self.path.clone().or_else(|| if cfg!(test) { None } else { std::env::var_os("PATH") });
        let gio = path.and_then(|p| crate::mcp::on_path_in(&p, "gio")).ok_or("there is no trash program (gio)")?;
        let mut c = Command::new(gio);
        c.args(["trash", "--"]).arg(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = crate::sys::own_group(&mut c).spawn().map_err(|e| format!("gio does not run: {}", e))?;
        let end = Instant::now() + LIMIT;
        let done = loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Ok(Some(s)) => break s.success(),
                _ => {
                    drop(Group(child)); // kills it
                    break false;
                }
            }
        };
        // looked at, not only believed
        let gone = file.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if done && gone { Ok(()) } else { Err("the trash did not take it".into()) }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::clipboard::testutil::FakeClip;

    #[test]
    fn a_file_is_moved_or_stays() {
        let f = FakeClip::new("trash");
        let file = f.0.join("-a file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(Trash::default().put(&file).unwrap_err().contains("no trash program") && file.exists());
        // says that it worked, and did nothing
        let f = f.add("gio", "exit 0");
        let trash = Trash { path: Some(f.0.clone().into()) };
        assert!(trash.put(&file).is_err() && file.exists());
        let f = f.add("gio", "exit 1");
        assert!(trash.put(&file).is_err() && file.exists());
        let f = f.add("gio", r#"[ "$#" = 3 ] && [ "$1 $2" = "trash --" ] && mv -- "$3" "$D/trashed""#);
        trash.put(&file).unwrap();
        assert!(!file.exists() && f.file("trashed") == "x");
    }
}
