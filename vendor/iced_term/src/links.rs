//! gridspace patch: clickable links and file paths in the terminal text.
//!
//! `find_link` looks at one logical line (wrapped rows joined) and the column
//! under the pointer and answers what is there: a web link (opened in the
//! default browser) or a file path (shown in Explorer). It is pure apart from
//! the `kind` callback, which tells it whether a path is a file, a folder or
//! missing, so the tests run without touching the disk.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    Url(String),
    Path(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Missing,
    File,
    Dir,
}

/// Up to this many words on each side are tried for a path with spaces in it.
const SPACE_WORDS: usize = 3;

/// The link under column `col` of `line`: its first and last column (the
/// part to underline) and what it points to. `cwd` resolves relative paths;
/// without it only absolute paths count.
pub fn find_link(
    line: &[char],
    col: usize,
    cwd: Option<&Path>,
    kind: &mut dyn FnMut(&Path) -> PathKind,
) -> Option<(usize, usize, LinkTarget)> {
    if col >= line.len() || is_delimiter(line[col]) {
        return None;
    }
    let words = words(line);
    let at = words.iter().position(|&(s, e)| s <= col && col <= e)?;
    let (ws, we) = words[at];
    let (s, e) = trim(line, ws, we)?;
    let text: String = line[s..=e].iter().collect();

    if let Some(url) = as_url(&text) {
        if col < s || col > e {
            return None;
        }
        return Some(match url.strip_prefix("file:///") {
            Some(path) => (s, e, LinkTarget::Path(PathBuf::from(percent_decode(path).replace('/', "\\")))),
            None => (s, e, LinkTarget::Url(url)),
        });
    }

    // A path: this word alone, or with its neighbours when that names
    // something that exists (C:\Program Files\...). The longest one that
    // exists wins; a missing absolute path still counts when its folder
    // exists (Explorer then opens that folder).
    let single = resolve(&text, cwd);
    let single_kind = single.as_ref().map(|p| kind(p));
    if let (Some(p), Some(PathKind::File | PathKind::Dir)) = (&single, single_kind) {
        return in_range(col, s, e, LinkTarget::Path(p.clone()));
    }
    let mut best: Option<(usize, usize, PathBuf)> = None;
    for back in 0..=SPACE_WORDS.min(at) {
        for fwd in 0..=SPACE_WORDS.min(words.len() - 1 - at) {
            if back == 0 && fwd == 0 {
                continue;
            }
            let (first, last) = (at - back, at + fwd);
            // Only words with single spaces between them.
            if (first..last).any(|i| words[i + 1].0 != words[i].1 + 2 || line[words[i].1 + 1] != ' ') {
                continue;
            }
            let Some((cs, ce)) = trim(line, words[first].0, words[last].1) else { continue };
            if best.as_ref().is_some_and(|(bs, be, _)| be - bs >= ce - cs) {
                continue;
            }
            let candidate: String = line[cs..=ce].iter().collect();
            if let Some(p) = resolve(&candidate, cwd) {
                if matches!(kind(&p), PathKind::File | PathKind::Dir) {
                    best = Some((cs, ce, p));
                }
            }
        }
    }
    if let Some((cs, ce, p)) = best {
        return in_range(col, cs, ce, LinkTarget::Path(p));
    }
    let p = single?;
    if p.is_absolute() && p.parent().is_some_and(|d| kind(d) == PathKind::Dir) {
        return in_range(col, s, e, LinkTarget::Path(p));
    }
    None
}

fn in_range(col: usize, s: usize, e: usize, t: LinkTarget) -> Option<(usize, usize, LinkTarget)> {
    (s <= col && col <= e).then_some((s, e, t))
}

/// Characters that end a word: spaces, quotes, and the box and symbol glyphs
/// Claude Code draws around text.
fn is_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '"' | '`' | '<' | '>' | '|' | '\0')
        || matches!(c as u32, 0x2300..=0x23FF | 0x2500..=0x27BF)
}

/// (first, last) column of every word.
fn words(line: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &c) in line.iter().enumerate() {
        match (is_delimiter(c), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                out.push((s, i - 1));
                start = None;
            },
            _ => {},
        }
    }
    if let Some(s) = start {
        out.push((s, line.len() - 1));
    }
    out
}

/// Drops punctuation around a word: quotes and an unmatched bracket on
/// either side, a full stop or comma after it. Brackets that pair up inside
/// stay (https://en.wikipedia.org/wiki/Rust_(language)).
fn trim(line: &[char], mut s: usize, mut e: usize) -> Option<(usize, usize)> {
    let count = |s: usize, e: usize, c: char| line[s..=e].iter().filter(|&&x| x == c).count();
    loop {
        if s > e {
            return None;
        }
        let (first, last) = (line[s], line[e]);
        let pair = |open: char, close: char| count(s, e, open) > count(s, e, close);
        if matches!(first, '(' | '[' | '{') && last == closing(first) && s + 1 < e {
            s += 1;
            e -= 1;
        } else if matches!(first, '\'' | '*' | '_') && s < e {
            s += 1;
        } else if matches!(first, '(' | '[' | '{') && pair(first, closing(first)) {
            s += 1;
        } else if matches!(last, '.' | ',' | ';' | '!' | '?' | '\'' | '*' | '_') {
            e = e.checked_sub(1)?;
        } else if last == ':' && !(e == s + 1 && line[s].is_ascii_alphabetic()) {
            e = e.checked_sub(1)?;
        } else if matches!(last, ')' | ']' | '}') && count(s, e, last) > count(s, e, opening(last)) {
            e = e.checked_sub(1)?;
        } else {
            return Some((s, e));
        }
    }
}

fn closing(c: char) -> char {
    match c {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

fn opening(c: char) -> char {
    match c {
        ')' => '(',
        ']' => '[',
        _ => '{',
    }
}

fn as_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for scheme in ["https://", "http://", "file:///", "ftp://", "mailto:"] {
        if lower.starts_with(scheme) && text.len() > scheme.len() + 1 {
            return Some(text.to_string());
        }
    }
    if lower.starts_with("www.") && text[4..].contains('.') {
        return Some(format!("https://{text}"));
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The text as a path on disk, or None when it cannot be one. Drops a
/// `:line` or `:line:col` suffix, expands `~` and `%VAR%`, reads Git Bash's
/// `/c/...` as `C:\...`, and joins relative paths to `cwd`. Network paths
/// (`\\server\...`) are left out: checking them can hang for seconds.
pub fn resolve(text: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let mut t = text.to_string();
    for _ in 0..2 {
        if let Some((head, tail)) = t.rsplit_once(':') {
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) && head.len() > 2 {
                t = head.to_string();
            }
        }
    }
    if t.starts_with("\\\\") || t.starts_with("//") {
        return None;
    }
    if let Some(rest) = t.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with(['\\', '/']) {
            t = format!("{}{rest}", std::env::var("USERPROFILE").ok()?);
        }
    }
    t = expand_vars(&t)?;
    let b = t.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        t = format!("{}:\\{}", (b[1] as char).to_ascii_uppercase(), &t[3..]);
    } else if b.len() == 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() {
        return None;
    }
    let t = t.replace('/', "\\");
    let b = t.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let rest = if drive { &t[2..] } else { &t[..] };
    if rest.is_empty() || rest.contains(['*', '?', '"', '<', '>', '|', ':']) {
        return None;
    }
    if drive {
        return Some(PathBuf::from(t));
    }
    // Relative: needs a folder separator or a file extension to look like a
    // path at all (plain words never are).
    let ext = t.rsplit_once('.').is_some_and(|(stem, e)| {
        !stem.is_empty() && (1..=8).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if !t.contains('\\') && !ext {
        return None;
    }
    if t.starts_with('\\') {
        return None;
    }
    Some(cwd?.join(t))
}

fn expand_vars(t: &str) -> Option<String> {
    if !t.contains('%') {
        return Some(t.to_string());
    }
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let j = after.find('%')?;
        let name = &after[..j];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        out.push_str(&std::env::var(name).ok()?);
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    /// A fake disk: these paths exist (a trailing \ marks a folder).
    fn disk(paths: &[&str]) -> impl FnMut(&Path) -> PathKind {
        let mut m: HashMap<String, PathKind> = HashMap::new();
        for p in paths {
            let (p, k) = match p.strip_suffix('\\') {
                Some(d) => (d.to_string(), PathKind::Dir),
                None => (p.to_string(), PathKind::File),
            };
            m.insert(p.to_ascii_lowercase(), k);
        }
        move |p: &Path| {
            let key = p.display().to_string().trim_end_matches('\\').to_ascii_lowercase();
            *m.get(&key).unwrap_or(&PathKind::Missing)
        }
    }

    fn at(line: &str, needle: &str) -> usize {
        line.find(needle).map(|b| line[..b].chars().count()).unwrap()
    }

    fn link(line: &str, hover: &str, cwd: Option<&str>, files: &[&str]) -> Option<(String, LinkTarget)> {
        let c = chars(line);
        let mut k = disk(files);
        let cwd = cwd.map(PathBuf::from);
        find_link(&c, at(line, hover), cwd.as_deref(), &mut k).map(|(s, e, t)| (c[s..=e].iter().collect(), t))
    }

    fn url(u: &str) -> LinkTarget {
        LinkTarget::Url(u.into())
    }

    fn path(p: &str) -> LinkTarget {
        LinkTarget::Path(PathBuf::from(p))
    }

    #[test]
    fn urls_drop_the_punctuation_around_them() {
        let l = "Open https://claude.ai/artifact/Qkc1h6 to see it.";
        assert_eq!(link(l, "claude.ai", None, &[]), Some(("https://claude.ai/artifact/Qkc1h6".into(), url("https://claude.ai/artifact/Qkc1h6"))));
        let l = "the page (https://github.com/x/y/pull/19), merged.";
        assert_eq!(link(l, "github", None, &[]).unwrap().1, url("https://github.com/x/y/pull/19"));
        let l = "See https://en.wikipedia.org/wiki/Rust_(language).";
        assert_eq!(link(l, "wiki/", None, &[]).unwrap().1, url("https://en.wikipedia.org/wiki/Rust_(language)"));
        let l = "docs at www.example.com/a?b=1&c=2, then";
        assert_eq!(link(l, "example", None, &[]).unwrap().1, url("https://www.example.com/a?b=1&c=2"));
        let l = "`https://x.io/q`";
        assert_eq!(link(l, "x.io", None, &[]).unwrap().1, url("https://x.io/q"));
    }

    #[test]
    fn plain_words_and_spaces_are_not_links() {
        assert_eq!(link("hello world", "world", Some(r"C:\work"), &[]), None);
        assert_eq!(link("a  b", " ", None, &[]), None);
        assert_eq!(link("https:// alone", "alone", None, &[]), None);
    }

    #[test]
    fn absolute_paths_with_and_without_a_line_number() {
        let files = [r"C:\work\tools\gridspace\src\main.rs", r"C:\work\tools\gridspace\src\"];
        let l = r"Look at C:\work\tools\gridspace\src\main.rs:744 for it.";
        assert_eq!(link(l, "gridspace", None, &files), Some((r"C:\work\tools\gridspace\src\main.rs:744".into(), path(r"C:\work\tools\gridspace\src\main.rs"))));
        let l = "Edited C:/work/tools/gridspace/src/main.rs:744:9.";
        assert_eq!(link(l, "main", None, &files).unwrap().1, path(r"C:\work\tools\gridspace\src\main.rs"));
        let l = r"folder `C:\work\tools\gridspace\src\` now";
        assert_eq!(link(l, "src", None, &files).unwrap().1, path(r"C:\work\tools\gridspace\src\"));
        let l = "bash said /c/work/tools/gridspace/src/main.rs";
        assert_eq!(link(l, "/c/", None, &files).unwrap().1, path(r"C:\work\tools\gridspace\src\main.rs"));
    }

    #[test]
    fn a_missing_file_counts_when_its_folder_exists() {
        let l = r"I will write C:\work\notes\new-note.md next";
        assert_eq!(link(l, "new-note", None, &[r"C:\work\notes\"]).unwrap().1, path(r"C:\work\notes\new-note.md"));
        assert_eq!(link(l, "new-note", None, &[]), None);
    }

    #[test]
    fn relative_paths_need_the_folder_and_must_exist() {
        let files = [r"C:\work\tools\gridspace\src\main.rs", r"C:\work\tools\gridspace\README.md"];
        let cwd = Some(r"C:\work\tools\gridspace");
        let l = "See src/main.rs:744 and README.md.";
        assert_eq!(link(l, "src/", cwd, &files), Some(("src/main.rs:744".into(), path(r"C:\work\tools\gridspace\src\main.rs"))));
        assert_eq!(link(l, "README", cwd, &files).unwrap().1, path(r"C:\work\tools\gridspace\README.md"));
        assert_eq!(link(l, "src/", None, &files), None);
        assert_eq!(link("See src/other.rs here", "src/", cwd, &files), None);
    }

    #[test]
    fn paths_with_spaces_are_found_from_any_word() {
        let files = [r"C:\Program Files\Brave Software\brave.exe"];
        let l = r"It is C:\Program Files\Brave Software\brave.exe, I think";
        for hover in ["Program", "Files", "Software", "brave.exe"] {
            assert_eq!(
                link(l, hover, None, &files),
                Some((r"C:\Program Files\Brave Software\brave.exe".into(), path(r"C:\Program Files\Brave Software\brave.exe"))),
                "hover {hover}"
            );
        }
    }

    #[test]
    fn variables_and_home_expand() {
        std::env::set_var("GS_LINK_TEST", r"C:\Data");
        assert_eq!(resolve(r"%GS_LINK_TEST%\x\y.json", None), Some(PathBuf::from(r"C:\Data\x\y.json")));
        assert_eq!(resolve(r"%NO_SUCH_VAR_GS%\y.json", None), None);
        assert_eq!(resolve(r"\\server\share\x", None), None);
        assert_eq!(resolve("C:", None), None);
    }

    #[test]
    fn file_urls_become_paths() {
        let l = "file:///C:/work/a%20b.txt";
        assert_eq!(link(l, "work", None, &[]).unwrap().1, path(r"C:\work\a b.txt"));
    }
}
