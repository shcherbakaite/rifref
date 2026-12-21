//! Formatted text for free text boxes: a small markup, `**bold**`, `*italic*`,
//! `[links](https://example.com)`, and lines that start with `# `, `## ` or `### ` for bigger
//! heading lines. `\*` is a literal star.
//!
//! The markup is kept as it is typed. [`tokens`] splits it into styled runs and the markers
//! around them, which the editor shows dimmed; [`lines`] gives just the styled text.

use std::ops::Range;

/// How a run of text looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    /// Size relative to the text box's font size (headings are bigger).
    pub scale: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self { bold: false, italic: false, scale: 1.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// Text shown in `style`; `text` has escapes resolved. `url` is set on a link's text.
    Text { range: Range<usize>, text: String, style: Style, url: Option<String> },
    /// Markup that isn't shown: `**`, `*`, `\` or a heading's `# `. `style` is the line's.
    Marker { range: Range<usize>, style: Style },
    /// A line break.
    Newline { range: Range<usize> },
}

/// Heading sizes for `#`, `##` and `###`.
const HEADINGS: [f32; 3] = [2.0, 1.5, 1.25];

/// The tokens of `src`, covering every byte of it in order.
pub fn tokens(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, line) in src.split('\n').enumerate() {
        if i > 0 {
            out.push(Token::Newline { range: start - 1..start });
        }
        line_tokens(line, start, &mut out);
        start += line.len() + 1;
    }
    out
}

/// A run of text in one style; `url` is set on link text.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub url: Option<String>,
}

/// The styled runs of each line (markers left out).
pub fn lines(src: &str) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = vec![Vec::new()];
    for t in tokens(src) {
        match t {
            Token::Text { text, style, url, .. } => {
                let line = lines.last_mut().unwrap();
                match line.last_mut() {
                    Some(prev) if prev.style == style && prev.url == url => prev.text.push_str(&text),
                    _ => line.push(Run { text, style, url }),
                }
            }
            Token::Newline { .. } => lines.push(Vec::new()),
            Token::Marker { .. } => {}
        }
    }
    lines
}

/// The size of the biggest text on a line, relative to the box's font size.
pub fn line_scale(line: &str) -> f32 {
    heading(line).map(|(_, s)| s).unwrap_or(1.0)
}

/// A heading prefix: its length (with the space) and size.
fn heading(line: &str) -> Option<(usize, f32)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    (1..=3)
        .contains(&hashes)
        .then_some(())
        .filter(|_| line.as_bytes().get(hashes) == Some(&b' '))
        .map(|_| (hashes + 1, HEADINGS[hashes - 1]))
}

#[derive(Clone, PartialEq)]
enum Raw {
    Char(char),
    Escaped(char),
    Star2,
    Star1,
    /// `[text](url)`: the line-relative range of the text, and the address.
    Link { text: Range<usize>, url: String },
}

/// Whether a link may be opened: web and mail addresses only, so a board from someone else
/// can't run `file:` or `javascript:` links.
pub fn is_safe_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:"].iter().any(|p| u.starts_with(p))
}

/// A `[text](url)` starting at byte `pos` of `line`: its total length, text range and url.
fn link_at(line: &str, pos: usize) -> Option<(usize, Range<usize>, String)> {
    let rest = line.get(pos..)?;
    if !rest.starts_with('[') {
        return None;
    }
    let close = rest.find("](")?;
    let text = &rest[1..close];
    let url_start = close + 2;
    let url_len = rest[url_start..].find(')')?;
    let url = &rest[url_start..url_start + url_len];
    if text.is_empty() || text.contains('[') || url.is_empty() || url.contains(char::is_whitespace) {
        return None;
    }
    Some((url_start + url_len + 1, pos + 1..pos + close, url.to_string()))
}

fn line_tokens(line: &str, base: usize, out: &mut Vec<Token>) {
    let mut style = Style::default();
    let mut pos = 0;
    if let Some((len, scale)) = heading(line) {
        style.scale = scale;
        style.bold = true;
        out.push(Token::Marker { range: base..base + len, style });
        pos = len;
    }
    let line_style = style;
    let mut inline_bold = false;
    // Split into characters, escapes and star markers, with their byte ranges.
    let mut raw: Vec<(Range<usize>, Raw)> = Vec::new();
    let bytes = line.as_bytes();
    while pos < line.len() {
        if let Some((len, text, url)) = link_at(line, pos) {
            raw.push((pos..pos + len, Raw::Link { text, url }));
            pos += len;
            continue;
        }
        let c = line[pos..].chars().next().unwrap();
        let (len, r) = match c {
            '\\' if matches!(bytes.get(pos + 1), Some(b'*' | b'\\')) => (2, Raw::Escaped(bytes[pos + 1] as char)),
            '*' if bytes.get(pos + 1) == Some(&b'*') => (2, Raw::Star2),
            '*' => (1, Raw::Star1),
            c => (c.len_utf8(), Raw::Char(c)),
        };
        raw.push((pos..pos + len, r));
        pos += len;
    }
    // A marker without a partner later on the line is just text.
    let mut paired = vec![false; raw.len()];
    for kind in [Raw::Star2, Raw::Star1] {
        let at: Vec<usize> = (0..raw.len()).filter(|&i| raw[i].1 == kind).collect();
        for pair in at.chunks_exact(2) {
            paired[pair[0]] = true;
            paired[pair[1]] = true;
        }
    }
    let mut run = String::new();
    let mut run_start = 0;
    let flush = |run: &mut String, start: usize, end: usize, style: Style, out: &mut Vec<Token>| {
        if !run.is_empty() {
            out.push(Token::Text { range: base + start..base + end, text: std::mem::take(run), style, url: None });
        }
    };
    for (i, (range, r)) in raw.iter().enumerate() {
        if let Raw::Link { text, url } = r {
            // `[` and `](url)` are markers around the link's text.
            flush(&mut run, run_start, range.start, style, out);
            out.push(Token::Marker { range: base + range.start..base + text.start, style });
            out.push(Token::Text {
                range: base + text.start..base + text.end,
                text: line[text.clone()].to_string(),
                style,
                url: Some(url.clone()),
            });
            out.push(Token::Marker { range: base + text.end..base + range.end, style });
            run_start = range.end;
            continue;
        }
        let marker = match r {
            Raw::Star2 | Raw::Star1 if paired[i] => true,
            Raw::Escaped(_) => {
                // The backslash is a marker; the escaped character is text.
                flush(&mut run, run_start, range.start, style, out);
                out.push(Token::Marker { range: base + range.start..base + range.start + 1, style });
                run_start = range.start + 1;
                run.push(match r {
                    Raw::Escaped(c) => *c,
                    _ => unreachable!(),
                });
                continue;
            }
            _ => false,
        };
        if marker {
            flush(&mut run, run_start, range.start, style, out);
            out.push(Token::Marker { range: base + range.start..base + range.end, style });
            match r {
                Raw::Star2 => inline_bold = !inline_bold,
                _ => style.italic = !style.italic,
            }
            // Headings stay bold.
            style.bold = inline_bold || line_style.bold;
            run_start = range.end;
        } else {
            if run.is_empty() {
                run_start = range.start;
            }
            match r {
                Raw::Char(c) => run.push(*c),
                Raw::Star2 => run.push_str("**"),
                Raw::Star1 => run.push('*'),
                Raw::Escaped(c) => run.push(*c),
                Raw::Link { .. } => unreachable!("handled above"),
            }
        }
    }
    flush(&mut run, run_start, line.len(), style, out);
}

/// Make the byte range `sel` of `src` a link: `[sel](https://)`, or `[link](https://)` with
/// nothing selected. Returns the new text and the range of the address, to type over.
pub fn make_link(src: &str, sel: Range<usize>) -> (String, Range<usize>) {
    let (a, b) = (sel.start.min(src.len()), sel.end.min(src.len()));
    let text = if a == b { "link" } else { &src[a..b] };
    let url = "https://";
    let s = format!("{}[{text}]({url}){}", &src[..a], &src[b..]);
    let start = a + text.len() + 3;
    (s, start..start + url.len())
}

/// Toggle a marker (`**` or `*`) around the byte range `sel` of `src`. With an empty
/// selection, a pair is put at the cursor with the cursor between them. Returns the new
/// text and the new selection (byte range).
pub fn toggle(src: &str, sel: Range<usize>, marker: &str) -> (String, Range<usize>) {
    let n = marker.len();
    let (a, b) = (sel.start.min(src.len()), sel.end.min(src.len()));
    // Already wrapped (markers just outside the selection): unwrap.
    if a >= n && src.get(a - n..a) == Some(marker) && src.get(b..b + n) == Some(marker) {
        let other = if marker == "*" { src.get(a.saturating_sub(2)..a) == Some("**") && src.get(b..b + 2) == Some("**") } else { false };
        if !other || src.get(a.saturating_sub(3)..a) == Some("***") {
            let s = format!("{}{}{}", &src[..a - n], &src[a..b], &src[b + n..]);
            return (s, a - n..b - n);
        }
    }
    // The selection includes the markers: unwrap.
    let inner = &src[a..b];
    if inner.len() >= 2 * n && inner.starts_with(marker) && inner.ends_with(marker) {
        let s = format!("{}{}{}", &src[..a], &inner[n..inner.len() - n], &src[b..]);
        return (s, a..b - 2 * n);
    }
    let s = format!("{}{marker}{}{marker}{}", &src[..a], inner, &src[b..]);
    (s, a + n..b + n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(src: &str) -> Vec<(String, bool, bool, f32)> {
        lines(src)
            .into_iter()
            .flatten()
            .map(|r| (r.text, r.style.bold, r.style.italic, r.style.scale))
            .collect()
    }

    #[test]
    fn links() {
        let l = lines("see [the report](https://example.com/a?b=1) now");
        let urls: Vec<_> = l[0].iter().map(|r| (r.text.as_str(), r.url.as_deref())).collect();
        assert_eq!(
            urls,
            vec![("see ", None), ("the report", Some("https://example.com/a?b=1")), (" now", None)]
        );
        // Links take the style around them.
        let l = lines("**[bold link](http://x.y)**");
        assert!(l[0][0].style.bold && l[0][0].url.as_deref() == Some("http://x.y"));
        // Not links: no address, spaces in it, or no closing parenthesis.
        for src in ["[a]()", "[a](b c)", "[a](http://x", "[](http://x)"] {
            assert!(lines(src).iter().flatten().all(|r| r.url.is_none()), "{src}");
        }
        assert!(is_safe_url("HTTPS://x") && is_safe_url("mailto:a@b.c"));
        assert!(!is_safe_url("javascript:alert(1)") && !is_safe_url("file:///C:/x.exe"));
        let (s, sel) = make_link("go here now", 3..7);
        assert_eq!(s, "go [here](https://) now");
        assert_eq!(&s[sel], "https://");
        let (s, sel) = make_link("x", 1..1);
        assert_eq!((s.as_str(), &"[link](https://)"[..]), ("x[link](https://)", "[link](https://)"));
        assert_eq!(&s[sel], "https://");
    }

    #[test]
    fn bold_italic_and_headings() {
        assert_eq!(
            runs("a **b** *c* d"),
            vec![
                ("a ".into(), false, false, 1.0),
                ("b".into(), true, false, 1.0),
                (" ".into(), false, false, 1.0),
                ("c".into(), false, true, 1.0),
                (" d".into(), false, false, 1.0),
            ]
        );
        assert_eq!(runs("***both***"), vec![("both".into(), true, true, 1.0)]);
        assert_eq!(runs("# Title *x*"), vec![("Title ".into(), true, false, 2.0), ("x".into(), true, true, 2.0)]);
        assert_eq!(runs("## Sub"), vec![("Sub".into(), true, false, 1.5)]);
        // Not headings: no space, or too many hashes.
        assert_eq!(runs("#tag"), vec![("#tag".into(), false, false, 1.0)]);
        assert_eq!(runs("#### x"), vec![("#### x".into(), false, false, 1.0)]);
        assert_eq!(line_scale("# a"), 2.0);
        assert_eq!(line_scale("plain"), 1.0);
    }

    #[test]
    fn unpaired_and_escaped_stars_stay_text() {
        assert_eq!(runs("2 * 3 = 6"), vec![("2 * 3 = 6".into(), false, false, 1.0)]);
        assert_eq!(runs("**open"), vec![("**open".into(), false, false, 1.0)]);
        assert_eq!(runs(r"\*not italic\*"), vec![("*not italic*".into(), false, false, 1.0)]);
        // Markup doesn't run across lines.
        assert_eq!(lines("**a\nb**").len(), 2);
        assert!(lines("**a\nb**").iter().flatten().all(|r| !r.style.bold));
    }

    #[test]
    fn tokens_cover_the_source_in_order() {
        let src = "# Head **b**\nplain \\* and *i*\n\nend";
        let mut at = 0;
        for t in tokens(src) {
            let r = match &t {
                Token::Text { range, .. } | Token::Marker { range, .. } | Token::Newline { range } => range.clone(),
            };
            assert_eq!(r.start, at, "{t:?}");
            at = r.end;
        }
        assert_eq!(at, src.len());
    }

    #[test]
    fn toggling_wraps_and_unwraps() {
        let (s, sel) = toggle("make this bold", 5..9, "**");
        assert_eq!((s.as_str(), sel.clone()), ("make **this** bold", 7..11));
        let (s, sel) = toggle(&s, sel, "**");
        assert_eq!((s.as_str(), sel), ("make this bold", 5..9));
        let (s, sel) = toggle("x", 1..1, "*");
        assert_eq!((s.as_str(), sel), ("x**", 2..2));
        let (s, sel) = toggle("a *b* c", 2..5, "*");
        assert_eq!((s.as_str(), sel), ("a b c", 2..3));
        // Italic inside bold: "**b**" selected as "b" gets its own stars.
        let (s, _) = toggle("**b**", 2..3, "*");
        assert_eq!(s, "***b***");
        assert_eq!(runs(&s), vec![("b".into(), true, true, 1.0)]);
    }
}
