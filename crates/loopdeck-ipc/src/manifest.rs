//! Discovery and TOML manifest parser for Choice A out-of-process plugins (`plugins/*/plugin.toml`).

use std::path::{Path, PathBuf};

use serde::Deserialize;
use tracing::warn;

fn default_enabled() -> bool {
    true
}

/// Metadata and launch specification parsed from `<plugin_dir>/plugin.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub command: Vec<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Discovered enabled plugin paired with its directory on disk.
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    pub dir: PathBuf,
    pub manifest: PluginManifest,
}

/// Scans immediate subdirectories of `plugins_dir` for `plugin.toml` manifests.
///
/// Missing `plugins_dir` simply returns an empty list so configurations without
/// third-party plugins start cleanly.
pub fn discover_plugins(plugins_dir: &Path) -> Vec<DiscoveredPlugin> {
    if !plugins_dir.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        return Vec::new();
    };

    let mut discovered = Vec::new();
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|res| res.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let manifest_path = dir.join("plugin.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let raw = match std::fs::read_to_string(&manifest_path) {
            Ok(s) => s,
            Err(err) => {
                warn!("failed to read {}: {err}", manifest_path.display());
                continue;
            }
        };
        let manifest: PluginManifest = match toml::from_str(&raw) {
            Ok(m) => m,
            Err(err) => {
                warn!("failed to parse {}: {err}", manifest_path.display());
                continue;
            }
        };
        if !manifest.enabled {
            continue;
        }
        if manifest.id.trim().is_empty() || manifest.command.is_empty() {
            warn!(
                "ignoring plugin manifest {} with empty id or command",
                manifest_path.display()
            );
            continue;
        }
        discovered.push(DiscoveredPlugin { dir, manifest });
    }

    discovered
}
