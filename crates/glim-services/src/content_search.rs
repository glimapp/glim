use crate::{
    limits,
    work::Cancellation,
    workspace::{search_roots, workspace_walk},
};
use anyhow::Result;
use std::{
    collections::VecDeque,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Match {
    pub path: PathBuf,
    pub line: u64,
    pub offset: u64,
    pub snippet: String,
}

#[derive(Default)]
pub struct Page {
    pub matches: Vec<Match>,
    pub more: bool,
    pub warning: Option<String>,
}

pub(crate) struct Collector {
    pub page: Page,
    skip: usize,
    failures: usize,
}
impl Collector {
    pub fn new(offset: usize) -> Self {
        Self {
            page: Page::default(),
            skip: offset,
            failures: 0,
        }
    }
    pub fn push(&mut self, found: Match) -> bool {
        if self.skip > 0 {
            self.skip -= 1;
            return true;
        }
        if self.page.matches.len() == limits::WORKSPACE_SEARCH_RESULTS {
            self.page.more = true;
            return false;
        }
        self.page.matches.push(found);
        true
    }
    pub fn failed(&mut self) {
        self.failures += 1;
    }
    pub fn finish(mut self) -> Page {
        if self.failures > 0 {
            self.page.warning = Some(
                crate::locale::tr("Some files could not be searched ({count}).")
                    .replace("{count}", &self.failures.to_string()),
            );
        }
        self.page
    }
}

pub(crate) fn text_candidate(path: &Path) -> bool {
    use glim_core::formats::FormatSet;
    ![
        FormatSet::Archive,
        FormatSet::ContainerReport,
        FormatSet::Sqlite,
        FormatSet::NativeMedia,
        FormatSet::NativeFont,
        FormatSet::NativeOffice,
        FormatSet::Iwork,
        FormatSet::Pdf,
        FormatSet::Safetensors,
        FormatSet::Image,
        FormatSet::Xmind,
    ]
    .into_iter()
    .any(|format| format.matches(path))
}

pub fn search(
    roots: &[PathBuf],
    query: &str,
    offset: usize,
    cancel: &Cancellation,
) -> Result<Page> {
    let mut output = Collector::new(offset);
    let query = Query::new(query);
    if query.is_empty() {
        return Ok(output.finish());
    }
    let roots = search_roots(roots);
    let mut buffer = vec![0; limits::WORKSPACE_CONTENT_BUFFER_BYTES];
    for root in roots {
        for entry in workspace_walk(&root)
            .sort_by_file_name(|a, b| a.cmp(b))
            .build()
        {
            cancel.check()?;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    output.failed();
                    continue;
                }
            };
            if !entry.file_type().is_some_and(|kind| kind.is_file())
                || !text_candidate(entry.path())
            {
                continue;
            }
            let result = (|| -> Result<()> {
                let mut file = File::open(entry.path())?;
                let mut scanner = Scanner::new(entry.path(), &query);
                loop {
                    cancel.check()?;
                    let count = file.read(&mut buffer)?;
                    if count == 0 {
                        scanner.finish(&mut output);
                        break;
                    }
                    if !scanner.feed(&buffer[..count], &mut output) {
                        break;
                    }
                }
                Ok(())
            })();
            if result.is_err() {
                cancel.check()?;
                output.failed();
            }
            if output.page.more {
                return Ok(output.finish());
            }
        }
    }
    Ok(output.finish())
}

pub(crate) struct Query<'a>(Vec<Needle<'a>>);

impl<'a> Query<'a> {
    pub fn new(query: &'a str) -> Self {
        let mut terms: Vec<_> = query.split_whitespace().collect();
        terms.sort_unstable();
        terms.dedup();
        Self(terms.into_iter().map(Needle::new).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn anchor(&self) -> Option<&'a str> {
        self.0
            .iter()
            .map(|needle| needle.term)
            .max_by_key(|term| term.len())
    }

    pub fn is_multi_term(&self) -> bool {
        self.0.len() > 1
    }
}

// KMP keeps matching across read boundaries without buffering an entire line.
struct Needle<'a> {
    term: &'a str,
    failure: Vec<usize>,
}

impl<'a> Needle<'a> {
    fn new(term: &'a str) -> Self {
        let pattern = term.as_bytes();
        let mut failure = vec![0; pattern.len()];
        for i in 1..pattern.len() {
            let mut prefix = failure[i - 1];
            while prefix > 0 && pattern[i] != pattern[prefix] {
                prefix = failure[prefix - 1];
            }
            if pattern[i] == pattern[prefix] {
                prefix += 1;
            }
            failure[i] = prefix;
        }
        Self { term, failure }
    }

    fn advance(&self, byte: u8, matched: &mut usize) -> bool {
        let pattern = self.term.as_bytes();
        if *matched == pattern.len() {
            return false;
        }
        while *matched > 0 && byte != pattern[*matched] {
            *matched = self.failure[*matched - 1];
        }
        if byte == pattern[*matched] {
            *matched += 1;
        }
        *matched == pattern.len()
    }
}

pub(crate) struct Scanner<'a> {
    path: &'a Path,
    query: &'a Query<'a>,
    matched: Vec<usize>,
    remaining: usize,
    first_offset: u64,
    position: u64,
    line: u64,
    first: bool,
    context: VecDeque<u8>,
    pending: Option<Vec<u8>>,
}

impl<'a> Scanner<'a> {
    pub fn new(path: &'a Path, query: &'a Query<'a>) -> Self {
        Self {
            path,
            query,
            matched: vec![0; query.0.len()],
            remaining: query.0.len(),
            first_offset: u64::MAX,
            position: 0,
            line: 1,
            first: true,
            context: VecDeque::new(),
            pending: None,
        }
    }

    pub fn for_record(path: &'a Path, query: &'a Query<'a>, line: u64, position: u64) -> Self {
        Self {
            line,
            position,
            first: false,
            ..Self::new(path, query)
        }
    }

    pub fn feed(&mut self, bytes: &[u8], output: &mut Collector) -> bool {
        if self.query.is_empty() {
            return false;
        }
        if self.first {
            self.first = false;
            if bytes.contains(&0)
                || std::str::from_utf8(bytes).is_err_and(|error| error.error_len().is_some())
            {
                return false;
            }
        }
        for &byte in bytes {
            if byte == 0 {
                return false;
            }
            if byte == b'\n' {
                if !self.finish(output) {
                    return false;
                }
                self.line += 1;
                self.matched.fill(0);
                self.remaining = self.query.0.len();
                self.first_offset = u64::MAX;
                self.context.clear();
            } else if let Some(snippet) = &mut self.pending {
                snippet.push(byte);
                if snippet.len() >= limits::WORKSPACE_CONTENT_SNIPPET_BYTES && !self.finish(output)
                {
                    return false;
                }
            } else if self.remaining > 0 {
                self.context.push_back(byte);
                while self.context.len() > limits::WORKSPACE_CONTENT_SNIPPET_BYTES / 2 {
                    self.context.pop_front();
                }
                for (needle, matched) in self.query.0.iter().zip(&mut self.matched) {
                    if needle.advance(byte, matched) {
                        self.remaining -= 1;
                        let offset = self.position + 1 - needle.term.len() as u64;
                        self.first_offset = self.first_offset.min(offset);
                    }
                }
                if self.remaining == 0 {
                    self.pending = Some(self.context.iter().copied().collect());
                }
            }
            self.position += 1;
        }
        true
    }
    pub fn finish(&mut self, output: &mut Collector) -> bool {
        if let Some(snippet) = self.pending.take() {
            output.push(Match {
                path: self.path.to_path_buf(),
                line: self.line,
                offset: self.first_offset,
                snippet: preview(&snippet),
            })
        } else {
            true
        }
    }
}

pub(crate) fn preview(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}
