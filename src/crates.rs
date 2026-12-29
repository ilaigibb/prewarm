use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;

use crate::util::{Error, Result, real, within};

/// A crate built from a folder rather than a registry or Git.
pub struct Crate {
    pub name: String,
    /// Relative to the checkout, with `/`.
    pub folder: String,
    /// Folders of the crates from folders it builds with.
    pub uses: Vec<String>,
    /// Folders of those only its tests, examples and benchmarks build with.
    pub dev_uses: Vec<String>,
    pub has_defaults: bool,
    /// Cargo flags that select its tests.
    pub tests: Vec<String>,
    /// Whether it is in the checkout's own workspace.
    pub member: bool,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    features: HashMap<String, serde::de::IgnoredAny>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    kind: Option<String>,
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    name: String,
    test: bool,
}

/// The crates from folders, by folder: the workspace's, and those they use outside it, such as in a
/// submodule. It follows the paths, as asking Cargo for the whole graph takes several times as long
/// and waits for every other Cargo that downloads.
pub fn crates(root: &Path) -> Result<BTreeMap<String, Crate>> {
    let mut crates = workspace(root, None)?;
    let mut read = BTreeMap::new();
    let mut waiting: Vec<_> = crates
        .values()
        .flat_map(|krate| krate.uses.iter().chain(&krate.dev_uses).cloned())
        .collect();
    while let Some(folder) = waiting.pop() {
        if crates.contains_key(&folder) {
            continue;
        }
        if !read.contains_key(&folder) {
            read.extend(workspace(root, Some(&root.join(&folder).join("Cargo.toml")))?);
        }
        let mut krate: Crate = read
            .remove(&folder)
            .ok_or_else(|| format!("Cargo does not know the crate in {folder}"))?;
        krate.member = false;
        // Cargo builds no tests of a crate outside the workspace.
        waiting.extend(krate.uses.iter().cloned());
        crates.insert(folder, krate);
    }
    Ok(crates)
}

/// The crates of the workspace at `root`, or of the one `manifest` belongs to.
fn workspace(root: &Path, manifest: Option<&Path>) -> Result<BTreeMap<String, Crate>> {
    let mut cargo = Command::new("cargo");
    cargo
        .args(["metadata", "--no-deps", "--offline", "--format-version", "1"])
        .current_dir(root)
        .stdin(Stdio::null());
    if let Some(manifest) = manifest {
        cargo.arg("--manifest-path").arg(manifest);
    }
    let output = cargo.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
    let inside = |folder: &Path| -> Result<String> {
        within(root, &real(folder)?)
            .ok_or_else(|| Error::from(format!("{} is outside the checkout", folder.display())))
    };
    metadata
        .packages
        .into_iter()
        .map(|package| {
            let folder =
                inside(package.manifest_path.parent().ok_or("a manifest is in a folder")?)?;
            let uses = |dev: bool| -> Result<Vec<String>> {
                package
                    .dependencies
                    .iter()
                    .filter(|dependency| (dependency.kind.as_deref() == Some("dev")) == dev)
                    .filter_map(|dependency| dependency.path.as_deref())
                    .map(inside)
                    .collect()
            };
            let tests = package.targets.iter().flat_map(|target| {
                let is = |kind: &str| target.kind.iter().any(|name| name == kind);
                if is("lib") || is("rlib") || is("cdylib") || is("staticlib") || is("proc-macro") {
                    vec!["--lib".to_owned()]
                } else if is("bin") {
                    vec!["--bin".into(), target.name.clone()]
                } else if is("test") && target.test {
                    vec!["--test".into(), target.name.clone()]
                } else {
                    Vec::new()
                }
            });
            let krate = Crate {
                folder: folder.clone(),
                uses: uses(false)?,
                dev_uses: uses(true)?,
                has_defaults: package.features.contains_key("default"),
                tests: tests.collect(),
                name: package.name,
                member: true,
            };
            Ok((folder, krate))
        })
        .collect()
}
