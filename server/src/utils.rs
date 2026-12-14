use crate::core::file_mgr::legacy_unc_paths;
use path_slash::PathExt;
use ruff_text_size::{TextRange, TextSize};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt::Debug;
use std::ops::Range;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::{fs::{self, DirEntry}, path::{Path, PathBuf}, str::FromStr};

use crate::{tree::Tree, oyarn};

#[macro_export]
macro_rules! S {
    ($x: expr) => {
        String::from($x)
    };
}

#[macro_export]
macro_rules! Sy {
    ($x: expr) => {
        $crate::constants::OYarn::from($x)
    };
}

/// Whether the file on the disk starts with a byte order mark.
pub fn has_byte_order_mark(path: impl AsRef<std::path::Path>) -> bool {
    use std::io::Read;
    let mut start = [0; 3];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut start)).is_ok() && start == *b"\xEF\xBB\xBF"
}

/// The text of a source file, as an editor has it: without its byte order mark.
pub fn read_source(path: impl AsRef<std::path::Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    let mut text = match String::from_utf8(std::fs::read(path)?) {
        Ok(text) => text,
        Err(error) => {
            let is_xml = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("xml"));
            let latin = if is_xml { latin_xml(error.as_bytes()) } else { None };
            latin.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"))?
        },
    };
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    Ok(text)
}

/// The text of an XML file that declares one of the Latin encodings (`<?xml version="1.0" encoding="iso-8859-1"?>`).
fn latin_xml(bytes: &[u8]) -> Option<String> {
    let declaration = bytes.strip_prefix(b"<?xml")?;
    let declaration = String::from_utf8_lossy(&declaration[..declaration.windows(2).position(|end| end == b"?>")?]).to_ascii_lowercase();
    let rest = declaration.split_once("encoding")?.1.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let encoding = rest[1..].split(quote).next()?;
    if !matches!(encoding, "iso-8859-1" | "iso_8859-1" | "latin-1" | "latin1" | "l1" | "windows-1252" | "cp1252") {
        return None;
    }
    // what Windows has in place of the control characters
    const WINDOWS: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    let is_windows = encoding.ends_with("1252");
    Some(bytes.iter().map(|&byte| match byte {
        0x80..=0x9f if is_windows => WINDOWS[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }).collect())
}

/// The model a CSV data file loads, from its name without the extension: up to the first `-`, as
/// Odoo's `convert_csv_import` reads it (`filename.split('-')[0]`: `model-translated.csv`).
pub fn csv_model_name(file_stem: &str) -> &str {
    file_stem.split('-').next().unwrap_or(file_stem)
}

/// Whether `c` may be part of a name of Python.
pub fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The start and the end of the characters `is_part` accepts around `offset`, a boundary of a character of `text`.
pub fn word_around(text: &str, offset: usize, is_part: impl Fn(char) -> bool) -> (usize, usize) {
    let offset = offset.min(text.len());
    let length = |chars: &mut dyn Iterator<Item = char>| -> usize {
        chars.take_while(|&c| is_part(c)).map(char::len_utf8).sum()
    };
    (offset - length(&mut text[..offset].chars().rev()), offset + length(&mut text[offset..].chars()))
}

/// Where `name` stands in `text` as a word of its own.
pub fn word_indices<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(name)
        .map(|(index, _)| index)
        .filter(move |&index| {
            !text[..index].ends_with(is_name_char) && !text[index + name.len()..].starts_with(is_name_char)
        })
}

pub fn get_python_command() -> Option<String> {
    for cmd in &["python3", "python"] {
        if let Ok(output) = Command::new(cmd).arg("--version").output()
            && output.status.success() {
                return Some(S!(*cmd));
            }
    }
    None
}

/// `get_python_command()` memoized for the process lifetime
pub fn default_python_command() -> String {
    static CMD: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| get_python_command().unwrap_or_default());
    CMD.clone()
}

#[cfg(target_os = "windows")]
pub fn is_file_cs(path: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ffi::OsString;
    use winapi::um::fileapi::GetLongPathNameW;

    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut buf = vec![0u16; 32_768]; // extended MAX_PATH
    let len = unsafe {
        GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    };

    if len == 0 || len as usize >= buf.len() {
        return false;
    }

    let canonical = OsString::from_wide(&buf[..len as usize]);

    // Case-sensitive comparison
    canonical == OsStr::new(path) && std::path::Path::new(path).is_file()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn is_file_cs(path: &str) -> bool {
    let p = Path::new(path);
    p.is_file()
}

#[cfg(target_os = "windows")]
pub fn is_dir_cs(path: &str) -> bool {
    let mut p = Path::new(path);
    if p.is_dir() {
        while p.parent().is_some() {
            let mut found = false;
            if let Ok(entries) = fs::read_dir(p.parent().unwrap()) {
                for entry in entries.flatten() {
                    if entry.file_name() == p.components().next_back().unwrap().as_os_str() {
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                return false;
            }
            p = p.parent().unwrap();
        }
        return true;
    }
    false
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn is_dir_cs(path: &str) -> bool {
    let p = Path::new(path);
    p.is_dir()
}

//TODO use it?
pub fn is_symlink_cs(path: String) -> bool {
    match fs::canonicalize(path) {
        Ok(canonical_path) => {
            fs::metadata(canonical_path).unwrap().is_symlink()
        }
        Err(_err) => {
            false
        }
    }
}

pub trait ToFilePath {
    fn to_file_path(&self) -> Result<PathBuf, Box<dyn std::error::Error>>;
}

impl ToFilePath for lsp_types::Uri {
    fn to_file_path(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let s = self.as_str();
        // Detect legacy UNC path (file:////)
        if s.starts_with("file:////") {
            legacy_unc_paths().store(true, Ordering::Relaxed);
        }
        let str_repr = s.replace("file:////", "file://");
        let url = url::Url::from_str(&str_repr)?;
        let path = url.to_file_path().map_err(|_| Box::<dyn std::error::Error>::from("Failed to convert URL to file path"))?;
        if path.to_str().is_none() {
            return Err("The name of the file is not UTF-8".into());
        }
        Ok(path)
    }
}

pub trait PathSanitizer {
    fn sanitize_cow(&self) -> Cow<'_, str>;
    fn sanitize(&self) -> String;
    fn to_tree(&self) -> Tree;
    fn to_tree_path(&self) -> PathBuf;
}

impl PathSanitizer for Path {

    fn sanitize_cow(&self) -> Cow<'_, str> {
        #[cfg(windows)]
        {
            let mut path = self.to_slash_lossy();
            // check if path begins with //?/ if yes remove it
            // to handle extended-length path prefix
            // https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation
            if path.starts_with("\\\\?\\") {
                path = path[4..].to_string().into();
            }
            // Check if path begin with uppercase letter + ':'
            let mut chars = path.chars();
            if path.len() > 2
                && let (Some(disk), Some(':')) = (chars.next(), chars.next())
                && disk.is_ascii_uppercase()
            {
                let disk_letter = disk.to_ascii_lowercase();
                path = format!("{}{}", disk_letter, &path[1..]).into();
            }
            path
        }

        #[cfg(not(windows))]
        return self.to_slash_lossy();
    }

    fn sanitize(&self) -> String {
        self.sanitize_cow().into_owned()
    }

    fn to_tree(&self) -> Tree {
        // Drop extension it is .py or .pyi
        let modified_path = if let Some(ext) = self.extension().and_then(OsStr::to_str)
            && (ext == "py" || ext == "pyi")
        {
            let trimmed_path = self.with_extension("");
            // Drop __init__ or __manifest__ if they are the file name
            // Use the parent directory path
            if matches!(
                trimmed_path.file_name().and_then(OsStr::to_str),
                Some("__init__") | Some("__manifest__")
            ) {
                trimmed_path.parent().map(Path::to_path_buf).unwrap_or(trimmed_path)
            } else {
                trimmed_path
            }
        } else {
            self.to_path_buf()
        };
        Tree(
            modified_path
                .components()
                .map(|c| oyarn!("{}", c.as_os_str().to_string_lossy()))
                .collect(),
            vec![],
        )
    }

    /// Convert the path to a path valid for the tree structure (without __init__.py or __manifest__.py).
    fn to_tree_path(&self) -> PathBuf {
        if let Some(file_name) = self.file_name()
            && (file_name == "__init__.py" || file_name == "__manifest__.py") {
                return self.parent().unwrap().to_path_buf();
            }
        self.to_path_buf()
    }
}

pub trait MaxTextSize {
    const MAX: TextSize;
}

impl MaxTextSize for TextSize {
    const MAX: TextSize = TextSize::new(u32::MAX);
}

fn is_really_module(directory_path: &str, entry: &DirEntry) -> bool {
    let module_name = entry.file_name();
    let full_path = Path::new(directory_path).join(module_name).join("__manifest__.py");

    // Check if the file exists and is a regular file
    full_path.exists() && full_path.is_file()
}

pub fn is_addon_path(directory_path: &str) -> bool {
    fs::read_dir(directory_path)
    .into_iter()
    .flatten()
    .flatten()
    .any(|entry| is_really_module(directory_path, &entry))
}

pub fn is_odoo_path(directory_path: &str) -> bool {
    let odoo_release_path = Path::new(directory_path).join("odoo").join("release.py");
    odoo_release_path.exists() && odoo_release_path.is_file()
}

pub fn is_python_path(path: &str) -> bool {
    match Command::new(path).arg("--version").output() {
        Ok(output) => output.status.success(),
        Err(_) => false,
    }
}

pub fn string_fuzzy_contains(string: &str, pattern: &str) -> bool {
    let mut pattern_char_iter = pattern.chars();
    let mut pattern_char = match pattern_char_iter.next() {
        Some(c) => c.to_ascii_lowercase(),
        None => return true,
    };
    for char in string.chars() {
        if char.to_ascii_lowercase() == pattern_char {
            pattern_char = match pattern_char_iter.next() {
                Some(c) => c.to_ascii_lowercase(),
                None => {
                    return true;
                }
            };
        }
    }
    false
}


/// Implement only for types whose own range is already in byte offsets: this
/// does no unit conversion.
pub trait TextRanged {
    fn text_range(&self) -> TextRange;
}

impl TextRanged for roxmltree::Node<'_, '_> {
    fn text_range(&self) -> TextRange {
        range_to_text_range(self.range())
    }
}

impl TextRanged for roxmltree::Attribute<'_, '_> {
    fn text_range(&self) -> TextRange {
        range_to_text_range(self.range())
    }
}

/// Converts a range of byte offsets to TextRange.
pub fn range_to_text_range<T>(range: Range<T>) -> TextRange
where
    T: TryInto<TextSize>,
    T::Error: Debug,
{
    TextRange::new(range.start.try_into().unwrap(), range.end.try_into().unwrap())
}

pub fn text_range_to_range(text_range: &TextRange) -> Range<usize> {
    Range {
        start: text_range.start().into(),
        end: text_range.end().into(),
    }
}

/// Expand a language code into itself and its base language (if applicable).
/// E.g., "fr_BE" yields ["fr_BE", "fr"], while "en" yields just ["en"].
pub fn expand_language_code(code: &str) -> impl Iterator<Item = String> + use<> {
    let lang = code.to_string();
    let base = code.split_once('_').map(|(b, _)| b.to_string());
    std::iter::once(lang).chain(base)
}

#[macro_export]
macro_rules! warn_or_panic {
    ($($arg:tt)*) => {
        if *$crate::constants::IS_RELEASE {
            let bt = std::backtrace::Backtrace::force_capture();
            tracing::warn!("{}\nBacktrace:\n{:?}", format!($($arg)*), bt);
        } else {
            panic!($($arg)*);
        }
    }
}

/// Drop-in replacements for `std::collections::HashMap`/`HashSet` that use
/// `rustc_hash::FxBuildHasher` (a fast, non-cryptographic hasher). OdooLS only ever
/// hashes its own internal keys, so the HashDoS resistance of the std SipHash default
/// is dead weight. The hasher is baked in (no third type parameter) so that
/// `HashMap::default()` infers a concrete type.
pub type HashMap<K, V> = std::collections::HashMap<K, V, rustc_hash::FxBuildHasher>;
pub type HashSet<T> = std::collections::HashSet<T, rustc_hash::FxBuildHasher>;

/// `<user cache directory>/odoo-ls/<sub>`; `None` without a cache directory.
pub fn odoo_ls_cache_dir(sub: &str) -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("odoo-ls").join(sub))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sources are read as editors read them: without a byte order mark, XML files in the encoding they declare.
    #[test]
    fn sources() {
        let dir = std::env::temp_dir().join(format!("odoo_ls_sources_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |name: &str, bytes: &[u8]| {
            std::fs::write(dir.join(name), bytes).unwrap();
            read_source(dir.join(name)).ok()
        };
        for name in ["a.py", "a.js", "a.xml", "a.csv"] {
            assert_eq!(read(name, "\u{feff}é = 1".as_bytes()).as_deref(), Some("é = 1"), "{name}");
            assert!(has_byte_order_mark(dir.join(name)), "{name}");
        }
        for encoding in ["iso-8859-1", "Latin-1", "windows-1252"] {
            let declared = format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?><a>");
            let expected = format!("{declared}é</a>");
            assert_eq!(read("b.xml", &[declared.as_bytes(), b"\xe9</a>"].concat()), Some(expected), "{encoding}");
        }
        assert_eq!(read("c.xml", b"<?xml version='1.0' encoding='cp1252'?>\x80").as_deref(), Some("<?xml version='1.0' encoding='cp1252'?>€"));
        for (name, bytes) in [("d.xml", &b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\xe9"[..]), ("e.xml", b"<a>\xe9</a>"), ("f.py", b"# -*- coding: latin-1 -*-\n'\xe9'")] {
            assert_eq!(read(name, bytes), None, "{name}");
        }
        assert!(!has_byte_order_mark(dir.join("f.py")) && !has_byte_order_mark(dir.join("absent")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
