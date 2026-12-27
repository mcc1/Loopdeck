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

/// `capabilities` values the daemon understands in `plugin.toml`.
pub const KNOWN_CAPABILITIES: [&str; 3] = ["actions", "adjustments", "tile_render"];

/// Entries of `capabilities` that are not in [`KNOWN_CAPABILITIES`] (they are otherwise ignored).
pub fn unknown_capabilities(capabilities: &[String]) -> Vec<String> {
    capabilities
        .iter()
        .filter(|c| !KNOWN_CAPABILITIES.contains(&c.as_str()))
        .cloned()
        .collect()
}

/// What a hot reload must do to move from the running plugin set to the freshly discovered one.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReconcilePlan {
    /// Present only in the new list: start.
    pub add: Vec<String>,
    /// Present only in the running list: stop.
    pub remove: Vec<String>,
    /// Present in both, but the directory, `command` or `version` changed: stop and start again.
    pub restart: Vec<String>,
    /// Present in both and unchanged (a faulted one still gets another chance).
    pub keep: Vec<String>,
}

/// Compares running plugins with `desired` by id. The first entry of a duplicated id wins.
pub fn plan_reconcile(current: &[DiscoveredPlugin], desired: &[DiscoveredPlugin]) -> ReconcilePlan {
    let mut plan = ReconcilePlan::default();
    let mut seen = std::collections::HashSet::new();
    for want in desired {
        let id = &want.manifest.id;
        if !seen.insert(id.as_str()) {
            continue;
        }
        match current.iter().find(|c| &c.manifest.id == id) {
            None => plan.add.push(id.clone()),
            Some(have)
                if have.dir != want.dir
                    || have.manifest.command != want.manifest.command
                    || have.manifest.version != want.manifest.version =>
            {
                plan.restart.push(id.clone());
            }
            Some(_) => plan.keep.push(id.clone()),
        }
    }
    for have in current {
        if !seen.contains(have.manifest.id.as_str()) {
            plan.remove.push(have.manifest.id.clone());
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(id: &str, dir: &str, cmd: &[&str]) -> DiscoveredPlugin {
        DiscoveredPlugin {
            dir: PathBuf::from(dir),
            manifest: PluginManifest {
                id: id.to_owned(),
                name: String::new(),
                version: String::new(),
                command: cmd.iter().map(|s| (*s).to_owned()).collect(),
                enabled: true,
                capabilities: Vec::new(),
            },
        }
    }

    #[test]
    fn reconcile_adds_removes_restarts_and_keeps() {
        let current = vec![
            plugin("same", "d/same", &["a"]),
            plugin("gone", "d/gone", &["a"]),
            plugin("cmd", "d/cmd", &["old"]),
            plugin("moved", "d/old", &["a"]),
            plugin("bumped", "d/bumped", &["a"]),
        ];
        let mut desired = vec![
            plugin("same", "d/same", &["a"]),
            plugin("new", "d/new", &["a"]),
            plugin("cmd", "d/cmd", &["new"]),
            plugin("moved", "d/new", &["a"]),
            plugin("bumped", "d/bumped", &["a"]),
            plugin("new", "d/dup", &["b"]),
        ];
        desired[4].manifest.version = "0.2.0".to_owned();
        let plan = plan_reconcile(&current, &desired);
        assert_eq!(plan.add, vec!["new"]);
        assert_eq!(plan.remove, vec!["gone"]);
        assert_eq!(plan.restart, vec!["cmd", "moved", "bumped"]);
        assert_eq!(plan.keep, vec!["same"]);
    }

    #[test]
    fn unknown_capabilities_lists_only_unrecognised_values() {
        let caps: Vec<String> = ["actions", "tile_render", "teleport", "adjustments", "x"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(unknown_capabilities(&caps), vec!["teleport", "x"]);
        assert!(unknown_capabilities(&[]).is_empty());
    }
}
