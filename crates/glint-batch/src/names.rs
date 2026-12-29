use crate::{expected_format, extension_for, Conflict, Job, Planned};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Widest zero-padded counter, `{n:9}`.
const MAX_COUNTER_WIDTH: usize = 9;

/// A piece of a name pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Text(String),
    Name,
    /// Zero-padded to this many digits.
    Counter(usize),
    Width,
    Height,
    /// Anything else in braces, or a brace that is never closed.
    Unknown(String),
}

pub(crate) fn parse(pattern: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            tokens.push(Token::Text(rest[..open].to_owned()));
        }
        rest = &rest[open..];
        let end = rest.find('}').map_or(rest.len(), |i| i + 1);
        let (token, after) = rest.split_at(end);
        tokens.push(match token {
            "{name}" => Token::Name,
            "{n}" => Token::Counter(1),
            "{w}" => Token::Width,
            "{h}" => Token::Height,
            _ => token
                .strip_prefix("{n:")
                .and_then(|t| t.strip_suffix('}')?.parse().ok())
                .filter(|width| (1..=MAX_COUNTER_WIDTH).contains(width))
                .map_or_else(|| Token::Unknown(token.to_owned()), Token::Counter),
        });
        rest = after;
    }
    if !rest.is_empty() {
        tokens.push(Token::Text(rest.to_owned()));
    }
    tokens
}

pub(crate) fn uses_size(pattern: &str) -> bool {
    parse(pattern).iter().any(|t| matches!(t, Token::Width | Token::Height))
}

/// The file name without extension. Without a `size` its placeholders stay in the name.
pub(crate) fn expand(tokens: &[Token], source: &Path, number: u64, size: Option<(u32, u32)>) -> String {
    let mut name = String::new();
    for token in tokens {
        match token {
            Token::Text(text) | Token::Unknown(text) => name.push_str(text),
            Token::Name => name.push_str(&source.file_stem().unwrap_or_default().to_string_lossy()),
            Token::Counter(width) => name.push_str(&format!("{number:0width$}")),
            Token::Width => name.push_str(&size.map_or("{w}".to_owned(), |s| s.0.to_string())),
            Token::Height => name.push_str(&size.map_or("{h}".to_owned(), |s| s.1.to_string())),
        }
    }
    name
}

/// Hands out target names so that no two pictures of a batch get the same one.
pub(crate) struct Names {
    /// Real location of each folder seen, so that one reached by two spellings is recognised.
    folders: HashMap<PathBuf, PathBuf>,
    sources: HashSet<PathBuf>,
    claimed: HashSet<PathBuf>,
    /// Next number to try for a name that was taken.
    next: HashMap<PathBuf, u32>,
}

impl Names {
    pub fn new(sources: &[PathBuf]) -> Self {
        let mut names = Self {
            folders: HashMap::new(),
            sources: HashSet::new(),
            claimed: HashSet::new(),
            next: HashMap::new(),
        };
        names.sources = sources.iter().map(|s| names.key(s)).collect();
        names
    }

    /// The target of the source at `index`, as far as it is known before the picture is read.
    pub fn target(&mut self, source: &Path, index: usize, job: &Job) -> PathBuf {
        let extension = extension_for(source, expected_format(source, job));
        self.target_with(source, index, job, &extension, None)
    }

    pub fn target_with(
        &mut self,
        source: &Path,
        index: usize,
        job: &Job,
        extension: &str,
        size: Option<(u32, u32)>,
    ) -> PathBuf {
        let number = u64::from(job.start_number) + index as u64;
        let name = expand(&parse(&job.name), source, number, size);
        let target = job.destination.folder_for(source).join(format!("{name}.{extension}"));
        self.claim(source, target, job.conflict)
    }

    /// Reserves `target`, or a numbered variant of it when it is taken.
    pub fn claim(&mut self, source: &Path, target: PathBuf, conflict: Conflict) -> PathBuf {
        let own = self.key(source);
        let wanted = self.key(&target);
        if self.is_free(&wanted, &own, &target, conflict) {
            self.claimed.insert(wanted);
            return target;
        }
        let stem = target.file_stem().unwrap_or_default().to_string_lossy();
        let extension = target.extension().unwrap_or_default().to_string_lossy();
        let mut n = self.next.get(&wanted).copied().unwrap_or(2);
        loop {
            let numbered = target.with_file_name(format!("{stem} ({n}).{extension}"));
            let key = self.key(&numbered);
            n = n.saturating_add(1);
            if self.is_free(&key, &own, &numbered, conflict) {
                self.next.insert(wanted, n);
                self.claimed.insert(key);
                return numbered;
            }
        }
    }

    /// An existing file does not make a name unavailable for `Skip`: the picture is then skipped. Replacing
    /// another source of the batch is never allowed, as it may not have been read yet.
    fn is_free(&self, key: &Path, own: &Path, path: &Path, conflict: Conflict) -> bool {
        !self.claimed.contains(key)
            && match conflict {
                Conflict::Number => !path.exists(),
                Conflict::Overwrite => key == own || !self.sources.contains(key),
                Conflict::Skip => true,
            }
    }

    /// Identifies a file the way Windows does, ignoring case.
    pub fn key(&mut self, path: &Path) -> PathBuf {
        let folder = path.parent().unwrap_or(Path::new(""));
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if let Some(real) = self.folders.get(folder) {
            return real.join(name);
        }
        let lookup = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
        let real = fs::canonicalize(lookup).unwrap_or_else(|_| folder.to_path_buf());
        let key = real.join(name);
        self.folders.insert(folder.to_path_buf(), real);
        key
    }
}

/// Where each file would go, without writing anything.
///
/// `{w}` and `{h}` stay in the names, as [`run`](crate::run) only fills them in once it has read a picture. With
/// `Format::Keep`, a kind of file Glint cannot write gets its extension from a guess at whether it is transparent.
pub fn plan(sources: &[PathBuf], job: &Job) -> Vec<Planned> {
    let mut names = Names::new(sources);
    let target = |(i, source): (usize, &PathBuf)| Planned { source: source.clone(), target: names.target(source, i, job) };
    sources.iter().enumerate().map(target).collect()
}
