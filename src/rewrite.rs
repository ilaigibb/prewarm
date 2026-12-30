//! Points what a copied build output says about other checkouts at this one. The times of the files
//! stay, since Cargo compares them.

use std::{
    borrow::Cow,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use crate::util::{modified, plain, set_modified, within};

pub struct Paths<'a> {
    from: Vec<Cow<'a, str>>,
    to: Vec<Cow<'a, str>>,
    /// Where every checkout builds, such as `target/debug`.
    output: Vec<&'a str>,
}

/// How a path separates its folders: `\\` where JSON or Rust quotes it.
#[derive(Clone, Copy)]
enum Separator {
    Slash,
    Back,
    Quoted,
}

impl Separator {
    fn at(text: &[u8]) -> Option<(Self, usize)> {
        match text {
            [b'/', ..] => Some((Self::Slash, 1)),
            [b'\\', b'\\', ..] if cfg!(windows) => Some((Self::Quoted, 2)),
            [b'\\', ..] if cfg!(windows) => Some((Self::Back, 1)),
            _ => None,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Slash => "/",
            Self::Back => r"\",
            Self::Quoted => r"\\",
        }
    }
}

fn same(left: &[u8], right: &[u8]) -> bool {
    // A shell may have spelled the drive letter in another case.
    if cfg!(windows) { left.eq_ignore_ascii_case(right) } else { left == right }
}

fn parts(path: &Path) -> Vec<Cow<'_, str>> {
    use std::path::Component;
    path.components()
        .filter_map(|part| match part {
            // Kept as an empty part, so a path starts with a separator.
            Component::RootDir => (!cfg!(windows)).then_some("".into()),
            part => Some(part.as_os_str().to_string_lossy()),
        })
        .collect()
}

impl<'a> Paths<'a> {
    /// `output` is where each checkout builds, relative to it.
    pub fn new(from: &'a Path, to: &'a Path, output: &'a str) -> Self {
        Self { from: parts(from), to: parts(to), output: output.split('/').collect() }
    }

    /// `text` with every path in `from` moved to `to`, and every path in any checkout's build
    /// output moved to this one's: an older copy may name a checkout since deleted. `None` when
    /// nothing moved.
    pub fn moved(&self, text: &[u8]) -> Option<Vec<u8>> {
        let mut moved = Vec::new();
        let (mut at, mut copied) = (0, 0);
        while at < text.len() {
            let before = at.checked_sub(1).map(|before| text[before]);
            if let Some((end, separator, inside)) = self.path(before, &text[at..]) {
                moved.extend_from_slice(&text[copied..at]);
                let inside = if inside { self.output.as_slice() } else { &[] };
                let parts = self.to.iter().map(Cow::as_ref).chain(inside.iter().copied());
                for part in parts {
                    moved.extend_from_slice(part.as_bytes());
                    moved.extend_from_slice(separator.text().as_bytes());
                }
                at += end;
                copied = at;
            } else {
                at += 1;
            }
        }
        if copied == 0 {
            return None;
        }
        moved.extend_from_slice(&text[copied..]);
        Some(moved)
    }

    /// A path to move that starts `text`: how much of it, how it separates folders, and whether
    /// that is up to a build output rather than up to a checkout.
    fn path(&self, before: Option<u8>, text: &[u8]) -> Option<(usize, Separator, bool)> {
        let starts = if cfg!(windows) {
            text.first()?.is_ascii_alphabetic() && text.get(1) == Some(&b':')
        } else {
            text.first() == Some(&b'/')
        };
        let part_of_another = before.is_some_and(|before| {
            before.is_ascii_alphanumeric() || (!cfg!(windows) && b"/._-".contains(&before))
        });
        if !starts || part_of_another {
            return None;
        }
        if let Some((end, separator)) = starts_with(text, &self.from) {
            return Some((end, separator, false));
        }
        // Every folder in the path, to find the build output in it.
        let mut at = if cfg!(windows) { 2 } else { 0 };
        let (separator, width) = Separator::at(&text[at..])?;
        at += width;
        loop {
            if let Some((end, _)) = starts_with(&text[at..], &self.output) {
                return Some((at + end, separator, true));
            }
            let length = text[at..].iter().position(|&byte| ends_part(byte))?;
            let (_, width) = Separator::at(&text[at + length..])?;
            if length == 0 {
                return None;
            }
            at += length + width;
        }
    }
}

fn ends_part(byte: u8) -> bool {
    byte < b' '
        || b"/\"';:<>|*?".contains(&byte)
        || (cfg!(windows) && byte == b'\\')
        || (!cfg!(windows) && byte == b' ')
}

/// How much of `text` is these folders, each with a separator after it.
fn starts_with(text: &[u8], parts: &[impl AsRef<str>]) -> Option<(usize, Separator)> {
    let mut at = 0;
    let mut first = None;
    for part in parts {
        let part = part.as_ref().as_bytes();
        if !same(text.get(at..at + part.len())?, part) {
            return None;
        }
        at += part.len();
        let (separator, width) = Separator::at(&text[at..])?;
        first.get_or_insert(separator);
        at += width;
    }
    Some((at, first?))
}

/// Moves the paths in one text file.
pub fn file(paths: &Paths, file: &Path) -> io::Result<()> {
    let mut opened = fs::File::open(file)?;
    let mut text = Vec::new();
    // Archives and object files can be large, and have a zero byte near their start.
    for part in [8 * 1024, u64::MAX] {
        opened.by_ref().take(part).read_to_end(&mut text)?;
        if text.contains(&0) {
            return Ok(());
        }
    }
    // Windows replaces no file that is open.
    drop(opened);
    match paths.moved(&text) {
        Some(moved) => replace(file, &moved),
        None => Ok(()),
    }
}

pub fn folder(paths: &Paths, folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            self::folder(paths, &entry.path())?;
        } else if kind.is_file() {
            file(paths, &entry.path())?;
        }
    }
    Ok(())
}

/// Points the files Cargo recorded a crate reading outside its folder, such as the workspace's
/// `Cargo.toml`, at `root`. Each is the longest ending of its path that is a file there. Cargo
/// would find them missing once their checkout is deleted, and compile the crate again. `top` is what
/// `root` holds.
pub fn dep_info(file: &Path, root: &Path, top: &[String]) -> io::Result<()> {
    let bytes = fs::read(file)?;
    let here = |path: &str| -> Option<PathBuf> {
        if !Path::new(path).is_absolute() {
            return None;
        }
        path.char_indices()
            .filter(|&(_, letter)| std::path::is_separator(letter))
            .map(|(at, _)| &path[at + 1..])
            .find(|rest| {
                let first = rest.split(std::path::is_separator).next().unwrap_or_default();
                top.iter().any(|name| name == first) && root.join(rest).is_file()
            })
            .map(|rest| root.join(rest.split(std::path::is_separator).collect::<PathBuf>()))
    };
    // In another format when Cargo changed it. The crate then compiles again at worst.
    match map_dep_info(&bytes, |_, path| Some(here(path)?.to_string_lossy().into_owned())) {
        Some(moved) if moved != bytes => replace(file, &moved),
        _ => Ok(()),
    }
}

/// The files in the checkout that Cargo recorded the crate in `folder` reading, by path from the
/// checkout.
pub fn read_files(bytes: &[u8], root: &Path, folder: &str) -> Vec<String> {
    let mut files = Vec::new();
    map_dep_info(bytes, |kind, path| {
        // Any other relative path starts in the build output.
        if kind == FROM_CRATE || Path::new(path).is_absolute() {
            files.extend(within(root, &plain(&root.join(folder).join(path))));
        }
        None
    });
    files
}

/// The kind of path that starts in the crate's folder.
const FROM_CRATE: u8 = 0;

/// Cargo's record of what a crate read: a version, the files (a kind, a path and maybe a
/// checksum), then environment variables. `None` when it is in another format.
fn map_dep_info(
    bytes: &[u8],
    mut moved: impl FnMut(u8, &str) -> Option<String>,
) -> Option<Vec<u8>> {
    struct Reader<'a> {
        left: &'a [u8],
        written: Vec<u8>,
    }
    impl<'a> Reader<'a> {
        fn take(&mut self, length: usize) -> Option<&'a [u8]> {
            let (taken, left) = self.left.split_at_checked(length)?;
            self.left = left;
            Some(taken)
        }
        fn keep(&mut self, length: usize) -> Option<&'a [u8]> {
            let taken = self.take(length)?;
            self.written.extend_from_slice(taken);
            Some(taken)
        }
        fn keep_size(&mut self) -> Option<usize> {
            let size = self.keep(4)?;
            Some(u32::from_le_bytes(size.try_into().ok()?) as usize)
        }
    }
    let mut reader = Reader { left: bytes, written: Vec::with_capacity(bytes.len()) };
    if reader.keep(6)? != [1, 0, 0, 0, 0xff, 1] {
        return None;
    }
    for _ in 0..reader.keep_size()? {
        let kind = reader.keep(1)?[0];
        let size = u32::from_le_bytes(reader.take(4)?.try_into().ok()?);
        let path = str::from_utf8(reader.take(size as usize)?).ok()?;
        let path = moved(kind, path).map_or(Cow::Borrowed(path), Cow::Owned);
        reader.written.extend_from_slice(&u32::try_from(path.len()).ok()?.to_le_bytes());
        reader.written.extend_from_slice(path.as_bytes());
        if reader.keep(1)? != [0] {
            reader.keep(8)?;
            let checksum = reader.keep_size()?;
            reader.keep(checksum)?;
        }
    }
    for _ in 0..reader.keep_size()? {
        let name = reader.keep_size()?;
        reader.keep(name)?;
        if reader.keep(1)? != [0] {
            let value = reader.keep_size()?;
            reader.keep(value)?;
        }
    }
    reader.left.is_empty().then_some(reader.written)
}

fn replace(file: &Path, content: &[u8]) -> io::Result<()> {
    let at = modified(file)?;
    fs::write(file, content)?;
    set_modified(file, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn paths_move_however_a_file_writes_them() {
        let (from, to) = (Path::new(r"D:\trees\old one"), Path::new(r"D:\trees\new"));
        let paths = Paths::new(from, to, "target/dev/debug");
        let moved = |text: &str| {
            paths.moved(text.as_bytes()).map(|moved| String::from_utf8(moved).unwrap())
        };
        for (text, expected) in [
            // The checkout copied from, plain, quoted, with slashes and in another case.
            (r"changed=D:\trees\old one\icon.ico", r"changed=D:\trees\new\icon.ico"),
            (r#"["d:\\Trees\\old one\\a.toml"]"#, r#"["D:\\trees\\new\\a.toml"]"#),
            ("D:/trees/old one/a", "D:/trees/new/a"),
            // The build output of a checkout nobody has any more.
            (
                r#"["C:\\gone\\target\\dev\\debug\\build\\a.toml"]"#,
                r#"["D:\\trees\\new\\target\\dev\\debug\\build\\a.toml"]"#,
            ),
            (
                r"a=E:\x\target\dev\debug\b;D:\trees\old one\c",
                r"a=D:\trees\new\target\dev\debug\b;D:\trees\new\c",
            ),
        ] {
            assert_eq!(moved(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            r"D:\trees\old one two\a",
            r"D:\trees\old one",
            r"C:\other\target\release\a",
            "https://trees/old one/target",
        ] {
            assert_eq!(moved(text), None, "{text}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn paths_move_however_a_file_writes_them() {
        let (from, to) = (Path::new("/trees/old"), Path::new("/trees/new"));
        let paths = Paths::new(from, to, "target/dev/debug");
        let moved = |text: &str| {
            paths.moved(text.as_bytes()).map(|moved| String::from_utf8(moved).unwrap())
        };
        for (text, expected) in [
            ("changed=/trees/old/icon.ico", "changed=/trees/new/icon.ico"),
            (r#"["/gone/target/dev/debug/a"]"#, r#"["/trees/new/target/dev/debug/a"]"#),
        ] {
            assert_eq!(moved(text).as_deref(), Some(expected), "{text}");
        }
        for text in ["/trees/older/a", "/trees/old", "x/trees/old/a", "/o/target/release/a"] {
            assert_eq!(moved(text), None, "{text}");
        }
    }
}
