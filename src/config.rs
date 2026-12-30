use std::{collections::BTreeMap, fs, path::Path};

use serde::Deserialize;

use crate::util::Result;

/// `prewarm.toml`, at the top of a checkout. Every setting may be left out, and so may the file.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    /// Where Cargo builds, in each checkout.
    pub target_dir: String,
    /// Folders in `target-dir` that a new checkout needs besides Cargo's own.
    pub copy: Vec<String>,
    /// Folders that must exist before Cargo runs.
    pub create: Vec<String>,
    /// Environment variables that change what compiles. A `*` at the end stands for any ending.
    pub env: Vec<String>,
    /// Files that may set the variables in `env`, read from the main checkout, then from this one.
    pub env_files: Vec<String>,
    /// Variables Cargo gets when the environment does not have them.
    pub set: BTreeMap<String, Value>,
    /// More arguments for rustc when it compiles these crates incrementally. Cargo does not see
    /// them, so a change here compiles nothing by itself.
    pub rustc: BTreeMap<String, Vec<String>>,
    /// Files and folders the build reads that are in no crate it uses.
    pub inputs: Vec<String>,
    /// A folder that tests get for temporary files, empty at each run. The system's own can be slow,
    /// but this one is in the repository, which a test that runs Git or Cargo there notices.
    pub test_temp: Option<String>,
    /// A file in the main checkout that gets one line of JSON per run.
    pub timings: Option<String>,
    pub programs: Option<Programs>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Value {
    Text(String),
    /// What this file in the checkout holds.
    File {
        file: String,
    },
}

/// The programs `build` makes. Other commands compile beside them, so all of them share crates.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Programs {
    pub packages: Vec<String>,
    /// More arguments for Cargo, such as features.
    #[serde(default)]
    pub args: Vec<String>,
    /// The programs' names, without `.exe`.
    pub bins: Vec<String>,
    /// Where finished programs go, in the main checkout.
    #[serde(default = "cache")]
    pub cache: String,
    /// The branch whose programs always stay in the cache.
    #[serde(default = "branch")]
    pub branch: String,
    /// The GitHub workflow that uploads programs `build` can download.
    pub workflow: Option<String>,
}

fn cache() -> String {
    "target/prewarm".into()
}

fn branch() -> String {
    "main".into()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            target_dir: "target".into(),
            copy: Vec::new(),
            create: Vec::new(),
            env: Vec::new(),
            env_files: Vec::new(),
            set: BTreeMap::new(),
            rustc: BTreeMap::new(),
            inputs: Vec::new(),
            test_temp: None,
            timings: None,
            programs: None,
        }
    }
}

impl Config {
    pub fn read(checkout: &Path) -> Result<Self> {
        let file = checkout.join("prewarm.toml");
        if !file.exists() {
            return Ok(Self::default());
        }
        toml::from_str(&fs::read_to_string(&file)?)
            .map_err(|error| format!("{}: {error}", file.display()).into())
    }
}
