//! Rust port of `paths.py`, `ffmpeg_runtime.py` and `whisper_runtime.py`.

use std::env;
use std::path::{Path, PathBuf};

pub const MODEL_NAME: &str = "base";
pub const MODEL_FILE: &str = "base.pt";
pub const SUBDIR: &str = "whisper_models";

pub fn project_root(package_root: &Path, executable: Option<&Path>, frozen: bool) -> Result<PathBuf, String> {
    if let Some(override_dir) = env::var_os("UNIPUS_DATA_DIR") {
        let root = PathBuf::from(override_dir);
        if !root.is_absolute() {
            return Err("UNIPUS_DATA_DIR must be an absolute app-private directory".to_string());
        }
        return Ok(root);
    }
    if !frozen {
        return Ok(package_root.parent().unwrap_or(package_root).to_path_buf());
    }
    let Some(exe) = executable else {
        return Ok(package_root.parent().unwrap_or(package_root).to_path_buf());
    };
    if cfg!(target_os = "macos") {
        for parent in exe.ancestors() {
            if parent.file_name().map(|n| n == "Contents").unwrap_or(false) {
                let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("~"));
                return Ok(home
                    .join("Library")
                    .join("Application Support")
                    .join("UnipusAI-Helper"));
            }
        }
    }
    Ok(exe.parent().unwrap_or(exe).to_path_buf())
}

pub fn platform_id() -> String {
    let arm = matches!(
        std::env::consts::ARCH,
        "aarch64" | "arm64"
    );
    let system = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    format!("{}-{}", system, if arm { "arm64" } else { "x64" })
}

pub fn candidate_roots(package_root: &Path, executable: Option<&Path>, frozen: bool) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(meipass) = env::var_os("_MEIPASS") {
        roots.push(PathBuf::from(meipass));
    }
    if frozen {
        if let Some(exe) = executable {
            roots.push(exe.parent().unwrap_or(exe).to_path_buf());
            if cfg!(target_os = "macos") {
                for parent in exe.ancestors() {
                    if parent.file_name().map(|n| n == "Contents").unwrap_or(false) {
                        roots.push(parent.join("Resources"));
                        roots.push(parent.join("Frameworks"));
                        roots.push(parent.join("MacOS"));
                        break;
                    }
                }
            }
        }
    }
    roots.push(package_root.to_path_buf());
    roots
}

pub fn bundled_ffmpeg_dir(
    package_root: &Path,
    executable: Option<&Path>,
    frozen: bool,
) -> Option<PathBuf> {
    let relative = Path::new("ffmpeg").join(platform_id());
    let exe_suffix = if cfg!(target_os = "windows") { ".exe" } else { "" };
    for base in candidate_roots(package_root, executable, frozen) {
        let candidate = base.join(&relative);
        if candidate.join(format!("ffmpeg{}", exe_suffix)).is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn bundled_whisper_dir(
    package_root: &Path,
    executable: Option<&Path>,
    frozen: bool,
) -> Option<PathBuf> {
    for base in candidate_roots(package_root, executable, frozen) {
        let candidate = base.join(SUBDIR);
        if candidate.join(MODEL_FILE).is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn bundled_whisper_model(
    package_root: &Path,
    executable: Option<&Path>,
    frozen: bool,
) -> Option<PathBuf> {
    bundled_whisper_dir(package_root, executable, frozen).map(|dir| dir.join(MODEL_FILE))
}

/// Idempotently prepend the bundled FFmpeg directory to PATH.
/// Returns the resolved directory on success.
pub fn ensure_ffmpeg_on_path(
    package_root: &Path,
    executable: Option<&Path>,
    frozen: bool,
) -> Option<PathBuf> {
    let directory = bundled_ffmpeg_dir(package_root, executable, frozen)?;
    let resolved = directory.canonicalize().unwrap_or(directory);
    let current = env::var_os("PATH").unwrap_or_default();
    let parts: Vec<PathBuf> = env::split_paths(&current).collect();
    let already = parts.iter().any(|part| {
        part.canonicalize().unwrap_or_else(|_| part.clone()) == resolved
    });
    if !already {
        let mut updated = vec![resolved.clone()];
        updated.extend(parts);
        if let Ok(joined) = env::join_paths(updated) {
            env::set_var("PATH", joined);
        }
    }
    env::set_var("UNIPUS_FFMPEG_DIR", &resolved);
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_id_is_expected_shape() {
        let id = platform_id();
        assert!(id.starts_with("win32-") || id.starts_with("darwin-") || id.starts_with("linux-"));
        assert!(id.ends_with("-x64") || id.ends_with("-arm64"));
    }
}
