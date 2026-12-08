//! Rust port of the platform-independent part of `unipus_helper/browser.py`.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::json_util::{as_text, JsonMap};

pub const DEFAULT_BROWSER: &str = "edge";

#[derive(Clone, Debug)]
pub struct BrowserSpec {
    pub key: String,
    pub display_name: String,
    pub profile_dir_name: String,
    pub windows_exe: String,
    pub windows_paths: Vec<String>,
    pub macos_paths: Vec<String>,
    pub which_names: Vec<String>,
    pub installer_url: Option<String>,
    pub manual_install_hint: Vec<String>,
    pub macos_package: String,
}

impl BrowserSpec {
    pub fn supports_auto_install(&self) -> bool {
        self.installer_url.is_some() && cfg!(target_os = "windows")
    }

    pub fn detect_install_path(&self) -> Option<PathBuf> {
        if let Some(path) = self.windows_app_path() {
            return Some(path);
        }
        for raw in self.platform_paths() {
            let path = PathBuf::from(expand_vars(&raw));
            if path.exists() {
                return Some(path);
            }
        }
        for command in &self.which_names {
            if let Some(path) = which(command) {
                return Some(path);
            }
        }
        None
    }

    fn windows_app_path(&self) -> Option<PathBuf> {
        if !cfg!(target_os = "windows") || self.windows_exe.is_empty() {
            return None;
        }
        let suffix = format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{}",
            self.windows_exe
        );
        for root in ["HKLM", "HKCU"] {
            if let Ok(output) = std::process::Command::new("reg")
                .args(["query", &format!(r"{}\{}", root, suffix), "/ve"])
                .output()
            {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    if let Some((_, value)) = line.split_once("REG_SZ") {
                        let path = PathBuf::from(value.trim());
                        if path.exists() {
                            return Some(path);
                        }
                    }
                }
            }
        }
        None
    }

    fn platform_paths(&self) -> Vec<String> {
        if cfg!(target_os = "macos") {
            return self.macos_paths.iter().map(|p| expand_home(p)).collect();
        }
        if !cfg!(target_os = "windows") {
            return Vec::new();
        }
        let mut paths = Vec::new();
        for raw in &self.windows_paths {
            let path = expand_vars(raw);
            if path.contains('%') || paths.contains(&path) {
                continue;
            }
            paths.push(path);
        }
        paths
    }
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            return PathBuf::from(home).join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

fn expand_vars(text: &str) -> String {
    let mut result = text.to_string();
    for key in [
        "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMFILES", "LOCALAPPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            result = result.replace(&format!("%{}%", key), &value.to_string_lossy());
        }
    }
    result
}

fn which(command: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(command);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let candidate = candidate.with_extension("exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn edge() -> BrowserSpec {
    BrowserSpec {
        key: "edge".into(),
        display_name: "Microsoft Edge".into(),
        profile_dir_name: "edge_cache".into(),
        windows_exe: "msedge.exe".into(),
        windows_paths: vec![
            r"%PROGRAMFILES(X86)%\Microsoft\Edge\Application\msedge.exe".into(),
            r"%PROGRAMFILES%\Microsoft\Edge\Application\msedge.exe".into(),
            r"%PROGRAMW6432%\Microsoft\Edge\Application\msedge.exe".into(),
            r"%LOCALAPPDATA%\Microsoft\Edge\Application\msedge.exe".into(),
        ],
        macos_paths: vec![
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into(),
            "~/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into(),
        ],
        which_names: vec!["msedge".into(), "microsoft-edge".into(), "microsoft-edge-stable".into()],
        installer_url: Some(
            "https://go.microsoft.com/fwlink/?linkid=2108834&Channel=Stable&language=zh-cn".into(),
        ),
        manual_install_hint: vec!["https://www.microsoft.com/edge".into()],
        macos_package: "microsoft-edge".into(),
    }
}

fn chrome() -> BrowserSpec {
    BrowserSpec {
        key: "chrome".into(),
        display_name: "Google Chrome".into(),
        profile_dir_name: "chrome_cache".into(),
        windows_exe: "chrome.exe".into(),
        windows_paths: vec![
            r"%PROGRAMFILES%\Google\Chrome\Application\chrome.exe".into(),
            r"%PROGRAMFILES(X86)%\Google\Chrome\Application\chrome.exe".into(),
            r"%PROGRAMW6432%\Google\Chrome\Application\chrome.exe".into(),
            r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe".into(),
        ],
        macos_paths: vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
            "~/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
        ],
        which_names: vec!["google-chrome".into(), "google-chrome-stable".into(), "chrome".into()],
        installer_url: None,
        manual_install_hint: vec!["https://www.google.com/chrome/".into()],
        macos_package: "google-chrome".into(),
    }
}

pub fn browsers() -> HashMap<String, BrowserSpec> {
    [edge(), chrome()]
        .into_iter()
        .map(|spec| (spec.key.clone(), spec))
        .collect()
}

pub fn normalize_browser(value: Option<&Value>, log: &dyn Fn(&str)) -> String {
    let text = value.map(as_text).unwrap_or_default();
    let text = text.trim().to_lowercase();
    let map = browsers();
    if map.contains_key(&text) {
        return text;
    }
    let aliases = HashMap::from([
        ("msedge", "edge"),
        ("microsoft-edge", "edge"),
        ("microsoft edge", "edge"),
        ("google-chrome", "chrome"),
        ("google chrome", "chrome"),
    ]);
    if let Some(target) = aliases.get(text.as_str()) {
        return (*target).to_string();
    }
    if !text.is_empty() {
        log(&format!(" 未知的 browser 配置值 '{}'，已回退到 {}", text, DEFAULT_BROWSER));
    }
    DEFAULT_BROWSER.to_string()
}

pub fn get_spec(value: Option<&Value>, log: &dyn Fn(&str)) -> BrowserSpec {
    browsers()[&normalize_browser(value, log)].clone()
}

pub fn spec_to_json(spec: &BrowserSpec) -> JsonMap {
    let mut map = JsonMap::new();
    map.insert("key".into(), serde_json::json!(spec.key));
    map.insert("display_name".into(), serde_json::json!(spec.display_name));
    map.insert("profile_dir_name".into(), serde_json::json!(spec.profile_dir_name));
    map.insert("supports_auto_install".into(), serde_json::json!(spec.supports_auto_install()));
    map.insert("installer_url".into(), spec.installer_url.as_ref().map(|s| serde_json::json!(s)).unwrap_or(serde_json::Value::Null));
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_aliases() {
        let noop = |_: &str| {};
        assert_eq!(normalize_browser(Some(&json!("msedge")), &noop), "edge");
        assert_eq!(normalize_browser(Some(&json!("google chrome")), &noop), "chrome");
        assert_eq!(normalize_browser(Some(&json!("unknown")), &noop), "edge");
    }
}
