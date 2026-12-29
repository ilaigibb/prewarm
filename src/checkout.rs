use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    config::Config,
    util::{Result, git, parallel, real},
};

/// One working copy of the repository.
pub struct Checkout {
    pub root: PathBuf,
    /// The main checkout, which keeps what every checkout shares.
    pub main: PathBuf,
    /// Every checkout there is, this one too.
    pub all: Vec<PathBuf>,
    pub config: Config,
}

impl Checkout {
    /// The checkout `folder` is in.
    pub fn find(folder: &Path) -> Result<Self> {
        let root = real(Path::new(&git(folder, &["rev-parse", "--show-toplevel"])?))?;
        let mut all = worktrees(&root)?;
        // Git gives each checkout of the parent its own copy of a submodule, which the submodule's
        // own list does not name.
        let parent = git(&root, &["rev-parse", "--show-superproject-working-tree"])?;
        if !parent.is_empty() {
            let parent = real(Path::new(&parent))?;
            let inside = root.strip_prefix(&parent)?;
            let copies = worktrees(&parent)?.into_iter().map(|parent| parent.join(inside));
            all.splice(0..0, copies.filter(|copy| copy.join(".git").exists()));
        }
        let main = all.first().cloned().unwrap_or_else(|| root.clone());
        Ok(Self { config: Config::read(&root)?, root, main, all })
    }

    pub fn target_dir(&self) -> PathBuf {
        path(&self.root, &self.config.target_dir)
    }
}

/// A path from settings, with the separators this system prints.
pub fn path(root: &Path, inside: &str) -> PathBuf {
    root.join(inside.split('/').collect::<PathBuf>())
}

fn worktrees(folder: &Path) -> Result<Vec<PathBuf>> {
    Ok(git(folder, &["worktree", "list", "--porcelain"])?
        .lines()
        .filter_map(|line| real(Path::new(line.strip_prefix("worktree ")?)).ok())
        .collect())
}

/// The submodules with files, by path from the checkout.
pub fn submodules(root: &Path) -> Vec<String> {
    let text = fs::read_to_string(root.join(".gitmodules")).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (key, path) = line.split_once('=')?;
            (key.trim() == "path").then(|| path.trim().to_owned())
        })
        .filter(|path| root.join(path).join(".git").exists())
        .collect()
}

/// Whether a path from the checkout is this folder or in it. The checkout itself is an empty path.
pub fn inside(folder: &str, path: &str) -> bool {
    folder.is_empty()
        || path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What Cargo would see change about a file or folder.
#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    /// The file as Git stores it.
    Blob(String),
    /// The names in a folder.
    Folder(BTreeSet<String>),
    /// Edited, new or not in Git, so never the same as another.
    Edited,
}

impl Content {
    pub fn same(&self, other: Option<&Self>) -> bool {
        *self != Self::Edited && other == Some(self)
    }
}

pub type State = HashMap<String, Content>;

/// Whether to compare every file with what Git recorded of it. It takes several times as long.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edits {
    Read,
    Ignore,
}

/// The files and folders under `paths`, in submodules too, by path from the checkout.
pub fn state(root: &Path, paths: &[String], edits: Edits) -> Result<State> {
    let submodules = submodules(root);
    let mut state = State::new();
    // Git refuses paths inside a submodule, so the submodule's own Git lists them.
    let mut asks: Vec<(&str, Vec<&str>)> = vec![(
        "",
        paths
            .iter()
            .map(String::as_str)
            .filter(|path| !submodules.iter().any(|submodule| inside(submodule, path)))
            .map(|path| if path.is_empty() { "." } else { path })
            .collect(),
    )];
    for submodule in &submodules {
        asks.push((
            submodule,
            paths
                .iter()
                .filter(|path| inside(submodule, path))
                .map(|path| path[submodule.len()..].trim_start_matches('/'))
                .map(|path| if path.is_empty() { "." } else { path })
                .collect(),
        ));
    }
    asks.retain(|(_, paths)| !paths.is_empty());
    for listed in parallel(&asks, asks.len(), |(folder, paths)| list(root, folder, paths, edits)) {
        state.extend(listed?);
    }
    let mut folders: HashMap<String, BTreeSet<String>> = HashMap::new();
    for file in state.keys() {
        let mut path = file.as_str();
        while let Some((folder, name)) = path.rsplit_once('/') {
            if !folders.entry(folder.into()).or_default().insert(name.into()) {
                break;
            }
            path = folder;
        }
    }
    state.extend(folders.into_iter().map(|(folder, names)| (folder, Content::Folder(names))));
    Ok(state)
}

/// The files under `paths` in the repository at `folder` of the checkout.
fn list(root: &Path, folder: &str, paths: &[&str], edits: Edits) -> Result<Vec<(String, Content)>> {
    let repository = root.join(folder);
    let ask =
        |flags: &[&str]| git(&repository, &[&["ls-files", "-z"], flags, &["--"], paths].concat());
    let changed = ["-m", "-o", "-d", "--exclude-standard"];
    let answers = parallel(&[&changed[..], &["-s"]], 2, |&flags| match edits {
        Edits::Ignore if flags == changed => Ok(String::new()),
        _ => ask(flags),
    });
    let [edited, tracked] = <[_; 2]>::try_from(answers).map_err(|_| "git gave no answer")?;
    let (edited, tracked) = (edited?, tracked?);
    let edited: HashSet<_> = edited.split('\0').filter(|path| !path.is_empty()).collect();
    let named = |path: &str| match folder {
        "" => path.to_owned(),
        _ => format!("{folder}/{path}"),
    };
    let unchanged = tracked.split('\0').filter_map(|entry| {
        // `<mode> <blob> <stage>\t<path>`
        let (details, path) = entry.split_once('\t')?;
        let mut details = details.split(' ');
        let (mode, blob) = (details.next()?, details.next()?);
        // Links and submodules have no time of their own.
        let file = mode != "120000" && mode != "160000" && !edited.contains(path);
        file.then(|| (named(path), Content::Blob(blob.into())))
    });
    let present = edited
        .iter()
        .filter(|path| repository.join(path).is_file())
        .map(|path| (named(path), Content::Edited));
    Ok(unchanged.chain(present).collect())
}
