//! Bridge token storage: generated once, kept in `%LOCALAPPDATA%\Loopdeck\appbridge\token.txt`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

const MIN_TOKEN_LEN: usize = 32;

/// Default token file location (`%LOCALAPPDATA%\Loopdeck\appbridge\token.txt`).
pub fn default_token_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Loopdeck").join("appbridge").join("token.txt")
}

pub fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Reads the stored token or creates one (64 hex chars). Never overwrites a valid token.
pub fn load_or_create(path: &Path) -> io::Result<String> {
    if let Ok(existing) = fs::read_to_string(path) {
        let t = existing.trim();
        if t.len() >= MIN_TOKEN_LEN {
            return Ok(t.to_owned());
        }
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let token = generate_token();
    fs::write(path, format!("{token}\n"))?;
    restrict_to_current_user(path);
    Ok(token)
}

/// Best effort: drop inherited ACLs and grant only the current user (Windows `icacls`).
fn restrict_to_current_user(path: &Path) {
    #[cfg(windows)]
    {
        if let Some(user) = std::env::var_os("USERNAME") {
            let grant = format!("{}:F", user.to_string_lossy());
            let _ = std::process::Command::new("icacls")
                .arg(path)
                .args(["/inheritance:r", "/grant:r", &grant])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_created_once_and_reused() {
        let dir = std::env::temp_dir().join(format!("appbridge-token-{}", Uuid::new_v4().simple()));
        let path = dir.join("token.txt");
        let a = load_or_create(&path).unwrap();
        assert_eq!(a.len(), 64);
        let b = load_or_create(&path).unwrap();
        assert_eq!(a, b);
        let _ = fs::remove_dir_all(&dir);
    }
}
