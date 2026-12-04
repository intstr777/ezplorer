//! The folder pane's typing filter, following fman (see MECHANICS.md, "Typing filter"):
//! the typed text is a case-insensitive regular expression searched anywhere in each item's
//! name; the cursor goes to the first item whose name *starts with* the typed text as plain
//! text. fman doesn't escape the text; a pattern that isn't valid here is searched as plain
//! text instead (fman's own reaction to one was never observed).
//!
//! The pattern language is the common part of Python's: literals, `.`, `^`, `$`, `[...]` with
//! ranges and `^` negation, `\d \w \s \D \W \S` and escaped characters, `*`, `+`, `?`,
//! `{m}`, `{m,}`, `{m,n}` (lazy `?` after them accepted), groups `( )` and `|`.

#[derive(Clone, Debug)]
enum Atom {
    Ch(char),
    Any,
    Class { negated: bool, items: Vec<ClassItem> },
    Group(Vec<Vec<Piece>>),
    Start,
    End,
}

#[derive(Clone, Debug)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Clone, Debug)]
struct Piece {
    atom: Atom,
    min: usize,
    max: usize,
}

/// The text typed into a pane, ready to test names with.
#[derive(Clone, Debug, Default)]
pub struct NameFilter {
    text: String,
    /// None when the text isn't a pattern this reader understands (searched as plain text).
    pattern: Option<Vec<Vec<Piece>>>,
}

impl NameFilter {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_string(), pattern: parse(&text.to_lowercase()).ok() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the text was read as a pattern (false: as plain text).
    #[cfg(test)]
    pub fn is_pattern(&self) -> bool {
        self.pattern.is_some()
    }

    /// Does the name stay in the list?
    pub fn keeps(&self, name: &str) -> bool {
        if self.text.is_empty() {
            return true;
        }
        let name: Vec<char> = name.to_lowercase().chars().collect();
        match &self.pattern {
            Some(alts) => (0..=name.len()).any(|start| alts.iter().any(|seq| seq_matches(seq, 0, &name, start, &mut |_| true))),
            None => {
                let text: Vec<char> = self.text.to_lowercase().chars().collect();
                name.windows(text.len().max(1)).any(|w| w == text.as_slice()) || text.is_empty()
            }
        }
    }

    /// Where the cursor may go: the name starts with the typed text, as plain text.
    pub fn starts(&self, name: &str) -> bool {
        name.to_lowercase().starts_with(&self.text.to_lowercase())
    }
}

// ---------- matching (backtracking) ----------

fn seq_matches(seq: &[Piece], at: usize, text: &[char], pos: usize, next: &mut dyn FnMut(usize) -> bool) -> bool {
    if at == seq.len() {
        return next(pos);
    }
    repeat(&seq[at], 0, text, pos, &mut |p| seq_matches(seq, at + 1, text, p, next))
}

fn repeat(piece: &Piece, count: usize, text: &[char], pos: usize, next: &mut dyn FnMut(usize) -> bool) -> bool {
    // as many as allowed first; a repeat that matched nothing doesn't go round again
    if count < piece.max
        && atom_matches(&piece.atom, text, pos, &mut |p| (p != pos || count < piece.min) && repeat(piece, count + 1, text, p, next))
    {
        return true;
    }
    count >= piece.min && next(pos)
}

fn atom_matches(atom: &Atom, text: &[char], pos: usize, next: &mut dyn FnMut(usize) -> bool) -> bool {
    match atom {
        Atom::Start => pos == 0 && next(pos),
        Atom::End => pos == text.len() && next(pos),
        Atom::Group(alts) => alts.iter().any(|seq| seq_matches(seq, 0, text, pos, next)),
        _ => match text.get(pos) {
            Some(&c) if char_matches(atom, c) => next(pos + 1),
            _ => false,
        },
    }
}

fn char_matches(atom: &Atom, c: char) -> bool {
    match atom {
        Atom::Ch(x) => *x == c,
        Atom::Any => c != '\n',
        Atom::Class { negated, items } => items.iter().any(|i| item_matches(i, c)) != *negated,
        _ => false,
    }
}

fn item_matches(item: &ClassItem, c: char) -> bool {
    match item {
        // names are lower-cased, so a range is tried in both cases
        ClassItem::Range(a, b) => {
            let within = |x: char| *a <= x && x <= *b;
            within(c) || c.to_uppercase().any(within)
        }
        ClassItem::Digit(yes) => c.is_numeric() == *yes,
        ClassItem::Word(yes) => (c.is_alphanumeric() || c == '_') == *yes,
        ClassItem::Space(yes) => c.is_whitespace() == *yes,
    }
}

// ---------- reading the pattern ----------

type Parsed<T> = Result<T, ()>;

fn parse(text: &str) -> Parsed<Vec<Vec<Piece>>> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let alts = alternatives(&chars, &mut at)?;
    if at != chars.len() {
        return Err(()); // a `)` without its `(`
    }
    Ok(alts)
}

fn alternatives(chars: &[char], at: &mut usize) -> Parsed<Vec<Vec<Piece>>> {
    let mut alts = vec![sequence(chars, at)?];
    while chars.get(*at) == Some(&'|') {
        *at += 1;
        alts.push(sequence(chars, at)?);
    }
    Ok(alts)
}

fn sequence(chars: &[char], at: &mut usize) -> Parsed<Vec<Piece>> {
    let mut seq: Vec<Piece> = Vec::new();
    while let Some(&c) = chars.get(*at) {
        let atom = match c {
            '|' | ')' => break,
            '(' => {
                *at += 1;
                if chars.get(*at) == Some(&'?') {
                    return Err(()); // (?:...), (?i) and the like aren't read here
                }
                let alts = alternatives(chars, at)?;
                if chars.get(*at) != Some(&')') {
                    return Err(());
                }
                Atom::Group(alts)
            }
            '[' => class(chars, at)?,
            '.' => Atom::Any,
            '^' => Atom::Start,
            '$' => Atom::End,
            '\\' => {
                *at += 1;
                escaped(*chars.get(*at).ok_or(())?)
            }
            '*' | '+' | '?' => return Err(()), // nothing to repeat
            '{' if quantifier(chars, *at).is_some() => return Err(()),
            other => Atom::Ch(other),
        };
        *at += 1;
        let (min, max) = match chars.get(*at) {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            Some('{') => match quantifier(chars, *at) {
                Some((min, max, end)) => {
                    *at = end - 1;
                    (min, max)
                }
                None => (1, 1),
            },
            _ => (1, 1),
        };
        if (min, max) != (1, 1) || matches!(chars.get(*at), Some('*' | '+' | '?')) {
            if matches!(atom, Atom::Start | Atom::End) {
                return Err(());
            }
            if matches!(chars.get(*at), Some('*' | '+' | '?' | '}')) {
                *at += 1;
            }
            // a lazy repeat finds the same names
            if chars.get(*at) == Some(&'?') {
                *at += 1;
            }
            if matches!(chars.get(*at), Some('*' | '+')) {
                return Err(()); // multiple repeat
            }
        }
        seq.push(Piece { atom, min, max });
    }
    Ok(seq)
}

/// `{m}`, `{m,}`, `{m,n}`, `{,n}` at `at`: (min, max, index after `}`). Anything else is a
/// plain `{`, as in Python.
fn quantifier(chars: &[char], at: usize) -> Option<(usize, usize, usize)> {
    let close = (at + 1..chars.len()).find(|&i| chars[i] == '}')?;
    let inside: String = chars[at + 1..close].iter().collect();
    let number = |s: &str| if s.is_empty() { Some(None) } else { s.parse::<usize>().ok().map(Some) };
    let (min, max) = match inside.split_once(',') {
        Some((a, b)) => (number(a)?.unwrap_or(0), number(b)?.unwrap_or(usize::MAX)),
        None => {
            let n = number(&inside)??;
            (n, n)
        }
    };
    (min <= max).then_some((min, max, close + 1))
}

fn escaped(c: char) -> Atom {
    let class = |item| Atom::Class { negated: false, items: vec![item] };
    match c {
        'd' => class(ClassItem::Digit(true)),
        'D' => class(ClassItem::Digit(false)),
        'w' => class(ClassItem::Word(true)),
        'W' => class(ClassItem::Word(false)),
        's' => class(ClassItem::Space(true)),
        'S' => class(ClassItem::Space(false)),
        't' => Atom::Ch('\t'),
        'n' => Atom::Ch('\n'),
        other => Atom::Ch(other),
    }
}

/// `[...]`, leaving `at` on its `]`.
fn class(chars: &[char], at: &mut usize) -> Parsed<Atom> {
    *at += 1;
    let negated = chars.get(*at) == Some(&'^');
    if negated {
        *at += 1;
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        let c = *chars.get(*at).ok_or(())?;
        if c == ']' && !first {
            break;
        }
        first = false;
        let low = if c == '\\' {
            *at += 1;
            match escaped(*chars.get(*at).ok_or(())?) {
                Atom::Ch(x) => x,
                Atom::Class { items: more, .. } => {
                    items.extend(more);
                    *at += 1;
                    continue;
                }
                _ => return Err(()),
            }
        } else {
            c
        };
        if chars.get(*at + 1) == Some(&'-') && chars.get(*at + 2).is_some_and(|&x| x != ']') {
            let mut high = chars[*at + 2];
            *at += 2;
            if high == '\\' {
                *at += 1;
                high = *chars.get(*at).ok_or(())?;
            }
            if high < low {
                return Err(());
            }
            items.push(ClassItem::Range(low, high));
        } else {
            items.push(ClassItem::Range(low, low));
        }
        *at += 1;
    }
    Ok(Atom::Class { negated, items })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &[&str] = &["notes.txt", "report.pdf", "readme.md", "Photo-01.JPG", "photo-02.jpg", "archive.zip", "score.txt", "Projects"];

    fn kept(text: &str) -> Vec<&'static str> {
        let f = NameFilter::new(text);
        FOLDER.iter().copied().filter(|n| f.keeps(n)).collect()
    }

    /// The spec's own examples (fman analysis, FILTER_SPEC.md section 9).
    #[test]
    fn the_examples_from_the_fman_analysis() {
        // the spec's table leaves out archive.zip, but "zip" has a p (search is anywhere)
        assert_eq!(kept("p"), ["report.pdf", "Photo-01.JPG", "photo-02.jpg", "archive.zip", "Projects"]);
        assert_eq!(kept("JPG"), ["Photo-01.JPG", "photo-02.jpg"]);
        assert_eq!(kept("re"), ["report.pdf", "readme.md", "score.txt"]);
        assert_eq!(kept("^p"), ["Photo-01.JPG", "photo-02.jpg", "Projects"]);
        assert_eq!(kept(r"\.txt$"), ["notes.txt", "score.txt"]);
        assert_eq!(kept("").len(), FOLDER.len());
    }

    #[test]
    fn the_cursor_rule_is_plain_text_from_the_start() {
        let f = NameFilter::new("re");
        assert!(f.starts("readme.md") && f.starts("Report.pdf") && !f.starts("score.txt"));
        assert!(!NameFilter::new("^p").starts("Photo-01.JPG"));
        assert!(!NameFilter::new("JPG").starts("Photo-01.JPG"));
    }

    #[test]
    fn more_of_the_pattern_language() {
        assert_eq!(kept("(jpg|zip)$"), ["Photo-01.JPG", "photo-02.jpg", "archive.zip"]);
        assert_eq!(kept(r"-\d\d"), ["Photo-01.JPG", "photo-02.jpg"]);
        assert_eq!(kept("[n-p]o"), ["notes.txt", "report.pdf"]);
        assert_eq!(kept("^[^a-p]"), ["report.pdf", "readme.md", "score.txt"]);
        assert_eq!(kept("o.*o"), ["Photo-01.JPG", "photo-02.jpg"]);
        assert_eq!(kept("e{2}"), Vec::<&str>::new());
        assert_eq!(kept("x?z"), ["archive.zip"]);
        assert_eq!(kept("^.{5}$"), Vec::<&str>::new());
        assert_eq!(kept("^.{8}$"), ["Projects"]);
        assert_eq!(kept("a+r"), ["archive.zip"]);
    }

    #[test]
    fn a_broken_pattern_is_searched_as_plain_text() {
        for broken in ["(", "[", "*a", "a)", "a**", "(?i)a", "\\"] {
            assert!(!NameFilter::new(broken).is_pattern(), "{broken}");
        }
        assert!(NameFilter::new("(1").keeps("file (1).txt"));
        assert!(!NameFilter::new("(1").keeps("file 1.txt"));
        assert!(NameFilter::new("[draft").keeps("[draft] memo.txt"));
        // a lone `{` is a plain character, as in Python
        assert!(NameFilter::new("a{b").is_pattern() && NameFilter::new("a{b").keeps("a{b}.txt"));
    }

    #[test]
    fn korean_and_case() {
        let f = NameFilter::new("보고");
        assert!(f.keeps("2026 보고서.hwp") && !f.keeps("회의록.txt") && f.starts("보고서.hwp"));
        assert!(NameFilter::new("[A-C]").keeps("archive.zip"));
        assert!(NameFilter::new("ZIP").keeps("archive.zip"));
    }
}
