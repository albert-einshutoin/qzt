//! Observation corpora under the reference benchmark's rules.
//!
//! Generated mode reproduces the reference trajectory bodies and `VERIFY-`
//! markers for a seed. Corpus mode reads each file whose text is not empty
//! after a Python-style `str.strip()` as one observation, verbatim, in path
//! order, and samples one real line per file as its needle. Lengths are counted
//! in Unicode code points (`char`s), as Python's `len()` counts them. Both draw from one `PyRandom(seed)` in the same order as the
//! reference, so the same seed selects the same data and needles.

use std::fs;
use std::path::{Path, PathBuf};

use crate::pyrandom::PyRandom;
use crate::sha256::sha256_hex;

const ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz0123456789 日本語 λ→✓\n";
const SCENARIOS: [&str; 5] = ["build", "test", "inspect", "search", "trace"];
const MIN_NEEDLE_CHARS: usize = 8;

/// One observation: the text to archive and the needle to find in it.
pub struct Observation {
    /// Stable identifier: the relative file path, or the generated command.
    pub id: String,
    /// Body as the reference benchmark sees it (lossy UTF-8 decode of the file).
    pub body: String,
    /// The exact text that must be found again.
    pub needle: String,
    /// Source-file facts for corpus mode.
    pub source: Option<SourceFile>,
}

/// Facts about the file an observation was read from.
pub struct SourceFile {
    /// File length in bytes.
    pub bytes: u64,
    /// Lowercase hexadecimal SHA-256 of the raw file bytes.
    pub sha256: String,
    /// Whether the file was not valid UTF-8, so `body` replaced invalid bytes
    /// with U+FFFD.
    pub lossy_decoded: bool,
}

/// The reference generator's synthetic observations.
///
/// Observation `i` has the needle `VERIFY-{seed}-{i:04}` and `source: None`.
/// Its body is a prefix, the needle verbatim, then a suffix. The prefix and
/// suffix characters (code points) are drawn with `rng.choice` from the
/// reference alphabet;
/// the needle's characters are not drawn. When `body_chars` is at least the
/// needle's length, the prefix has `body_chars / 2 - needle_chars / 2`
/// characters and the body has exactly `body_chars` characters; otherwise the
/// prefix and suffix are empty and the body is the needle alone.
///
/// # Panics
///
/// Panics with a capacity overflow when `observations` Observation values
/// cannot be allocated in one `Vec`, for example `observations == usize::MAX`.
pub fn generated(observations: usize, body_chars: usize, seed: u64) -> Vec<Observation> {
    let alphabet: Vec<char> = ALPHABET.chars().collect();
    let mut rng = PyRandom::new(seed);
    (0..observations)
        .map(|index| {
            let marker = format!("VERIFY-{seed}-{index:04}");
            let marker_chars = marker.chars().count();
            let prefix_len = (body_chars / 2).saturating_sub(marker_chars / 2);
            let prefix: String = (0..prefix_len).map(|_| *rng.choice(&alphabet)).collect();
            let suffix_len = body_chars.saturating_sub(prefix_len + marker_chars);
            let suffix: String = (0..suffix_len).map(|_| *rng.choice(&alphabet)).collect();
            Observation {
                id: format!(
                    "{} workspace/component_{}.txt --attempt {index}",
                    SCENARIOS[index % SCENARIOS.len()],
                    index % 11
                ),
                body: format!("{prefix}{marker}{suffix}"),
                needle: marker,
                source: None,
            }
        })
        .collect()
}

/// Observations read from a file or a directory tree.
///
/// `root` is resolved with [`fs::canonicalize`] first, so a symlinked `root`
/// is replaced by its target. A directory is walked recursively without
/// following directory symlinks; file symlinks are followed. An entry is taken
/// only if [`Path::is_file`] is true; entries that are not regular files after
/// following symlinks, including broken symlinks and entries whose metadata
/// cannot be read, are skipped rather than reported as errors.
///
/// Files are ordered component by component, comparing each name's bytes.
/// For UTF-8 names on Unix this is the code-point order of Python's
/// `sorted(Path.rglob("*"))`. It is case-sensitive, whereas `CPython` on
/// Windows compares paths case-insensitively, so the order (and with it the
/// sampled needles) can differ there; non-UTF-8 names can also sort
/// differently from Python.
///
/// Each file is decoded lossily as UTF-8; files whose text is empty after a
/// Python-style `str.strip()` are skipped. The `id` is the path relative to the
/// resolved `root` with `/` separators and lossy UTF-8 components, or, when
/// `root` is a file, the file name of the resolved path (a symlink's target
/// name, not the link's).
///
/// # Errors
///
/// Returns a message when `root` cannot be resolved, a directory cannot be
/// listed, a file cannot be read, or every file is empty after a Python-style
/// `str.strip()`.
///
/// # Panics
///
/// Panics if one file has more than `u32::MAX` needle candidates (see
/// [`sample_needle`]).
pub fn from_path(root: &Path, seed: u64) -> Result<Vec<Observation>, String> {
    let root = fs::canonicalize(root).map_err(|e| format!("cannot open corpus: {e}"))?;
    let files = if root.is_file() {
        vec![root.clone()]
    } else {
        files_in_path_order(&root)?
    };
    let mut rng = PyRandom::new(seed);
    let mut items = Vec::new();
    for path in files {
        let raw = fs::read(&path).map_err(|e| format!("cannot read corpus file: {e}"))?;
        let body = String::from_utf8_lossy(&raw).into_owned();
        if python_strip(&body).is_empty() {
            continue;
        }
        let id = relative_id(&root, &path);
        let needle = sample_needle(&body, &mut rng);
        items.push(Observation {
            id,
            needle,
            source: Some(SourceFile {
                bytes: raw.len() as u64,
                sha256: sha256_hex(&raw),
                lossy_decoded: body.as_bytes() != raw.as_slice(),
            }),
            body,
        });
    }
    if items.is_empty() {
        return Err("corpus has no file with visible text".to_owned());
    }
    Ok(items)
}

/// Recursive regular files, ordered component-wise by name bytes (see
/// [`from_path`] for how this relates to Python's order). Directory symlinks
/// are not followed; metadata errors make an entry count as neither a file
/// nor a directory, so it is skipped.
fn files_in_path_order(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("cannot list corpus: {e}"))?;
        for entry in entries {
            let path = entry
                .map_err(|e| format!("cannot list corpus: {e}"))?
                .path();
            let is_dir_link = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
                && path.is_dir();
            if path.is_dir() && !is_dir_link {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort_by(|a, b| a.components().cmp(b.components()));
    Ok(files)
}

fn relative_id(root: &Path, path: &Path) -> String {
    let relative = if path == root {
        Path::new(path.file_name().unwrap_or_default())
    } else {
        path.strip_prefix(root).unwrap_or(path)
    };
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// One real line of the body, long enough for a trigram index when possible.
///
/// Lines are split on `\n` with trailing `\r` characters removed. A line is a
/// candidate if it has at least 8 Unicode code points after a Python-style
/// `str.strip()` (Unicode `White_Space` plus U+001C..U+001F); code points that
/// are not whitespace count even when invisible, such as U+200B. The needle is
/// drawn with `rng.choice` from the candidates. Only when there is none, the
/// first line with the most code points (after removing trailing `\r`, before
/// stripping) is returned, whatever its length, and one draw is still
/// consumed, as in the reference.
///
/// # Panics
///
/// Panics if `body` has more than `u32::MAX` candidate lines.
pub fn sample_needle(body: &str, rng: &mut PyRandom) -> String {
    let lines: Vec<&str> = body
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let candidates: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| python_strip(line).chars().count() >= MIN_NEEDLE_CHARS)
        .collect();
    if candidates.is_empty() {
        // Python's max() keeps the first of equally long lines.
        let mut longest = lines[0];
        for line in &lines {
            if line.chars().count() > longest.chars().count() {
                longest = line;
            }
        }
        // The reference still calls choice() on the one-item list, consuming a draw.
        return (*rng.choice(&[longest])).to_owned();
    }
    (*rng.choice(&candidates)).to_owned()
}

/// `str.strip()` whitespace: Unicode `White_Space` plus the separators U+001C..U+001F.
fn python_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Corpus SHA-256 as the reference defines it: bodies joined with NUL.
pub fn corpus_sha256(items: &[Observation]) -> String {
    let mut hasher = crate::sha256::Sha256::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            hasher.update(b"\0");
        }
        hasher.update(item.body.as_bytes());
    }
    hasher.finish_hex()
}
