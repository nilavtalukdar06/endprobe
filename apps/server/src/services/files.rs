use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::compat::quoted;
use crate::error::Result;
use crate::{bail, tool_error};

const VARIABLE: &str = "API_TESTING_MCP_FILES_DIR";

#[derive(Debug)]
pub struct UserFile {
    pub path: PathBuf,
    pub name: String,
    pub bytes: Vec<u8>,
}

fn root() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(VARIABLE).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(&dir).canonicalize().map_err(|_| {
            tool_error!(
                "The files folder {} does not exist. With Docker, mount your project there, for \
                 example with -v \"$PWD\":/workspace:ro",
                quoted(&dir.to_string_lossy())
            )
        });
    }
    let current = std::env::current_dir()?.canonicalize()?;
    let home = directories::UserDirs::new().and_then(|user| user.home_dir().canonicalize().ok());
    if current.parent().is_none() || Some(&current) == home.as_ref() {
        bail!("Set {VARIABLE} to the folder that files may be read from");
    }
    Ok(current)
}

fn is_private(name: &str) -> bool {
    let name = name.to_lowercase();
    name == ".secret.key" || name.starts_with("app.db") || name.starts_with("app.before-")
}

pub fn read(path: &str, limit: usize) -> Result<UserFile> {
    read_under(&root()?, path, limit)
}

fn read_under(root: &Path, path: &str, limit: usize) -> Result<UserFile> {
    let shown = quoted(path);
    let found = root.join(path).canonicalize();
    let outside = || {
        tool_error!(
            "{shown} is outside {}, the folder that files may be read from. {VARIABLE} sets it",
            root.display()
        )
    };
    let found = found.map_err(|error| match error.kind() {
        ErrorKind::NotFound => tool_error!("There is no file {shown} in {}", root.display()),
        _ => tool_error!("{shown} cannot be read: {error}"),
    })?;
    if !found.starts_with(root) {
        return Err(outside());
    }
    let name = found.file_name().unwrap_or_default().to_string_lossy();
    let name = name.into_owned();
    if is_private(&name) {
        bail!("{shown} holds this server's own data and cannot be read");
    }
    if !found.is_file() {
        bail!("{shown} is not a file");
    }
    let mut bytes = Vec::new();
    File::open(&found)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| tool_error!("{shown} cannot be read: {error}"))?;
    if bytes.len() > limit {
        bail!("{shown} is larger than {limit} bytes");
    }
    Ok(UserFile {
        path: found,
        name,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_files_in_the_folder_are_read() {
        let base = std::env::temp_dir().join(format!("files-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(base.join("root/sub")).unwrap();
        let base = base.canonicalize().unwrap();
        let root = base.join("root");
        for name in ["root/sub/a.txt", "root/.secret.key", "root/app.db", "b.txt"] {
            fs::write(base.join(name), "12345").unwrap();
        }
        let read = |path: &str, limit| read_under(&root, path, limit);
        let error = |path: &str, limit| read(path, limit).unwrap_err().to_string();

        let file = read("sub/a.txt", 5).unwrap();
        assert_eq!(
            (file.name.as_str(), &file.bytes[..]),
            ("a.txt", &b"12345"[..])
        );
        assert!(read(root.join("sub/a.txt").to_str().unwrap(), 5).is_ok());
        assert!(error("sub/a.txt", 4).contains("larger"));
        assert!(error("../b.txt", 5).contains("outside"));
        assert!(error("nope", 5).contains("no file"));
        assert!(error("sub", 5).contains("not a file"));
        assert!(error(".secret.key", 5).contains("own data"));
        assert!(error("app.db", 5).contains("own data"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(base.join("b.txt"), root.join("link")).unwrap();
            symlink(root.join(".secret.key"), root.join("key.txt")).unwrap();
            assert!(error("link", 5).contains("outside"));
            assert!(error("key.txt", 5).contains("own data"));
        }
        fs::remove_dir_all(base).unwrap();
    }
}
