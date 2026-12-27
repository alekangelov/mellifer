//! Text from an agent, made safe to look at.

/// Characters that change how the ones around them look, or can't be seen.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// What an agent says: without escape sequences and control characters.
pub fn prose(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' | '\t' => out.push(c),
            '\u{1b}' => skip_escape(&mut it),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The rest of an escape sequence: a colour, a cursor move, a title.
fn skip_escape(it: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match it.peek() {
        Some('[') => {
            it.next();
            while let Some(c) = it.next_if(|c| !c.is_control()) {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    return;
                }
            }
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            while let Some(c) = it.next_if(|c| *c != '\n') {
                if c == '\u{7}' {
                    return;
                }
                if c == '\u{1b}' {
                    it.next_if_eq(&'\\');
                    return;
                }
            }
        }
        Some(c) if !c.is_control() => {
            it.next();
        }
        _ => {}
    }
}

/// Something the user decides on, like a command or a path: exactly what it
/// is, with what can't be seen written out. Cut to `max` characters.
pub fn exact(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (n, c) in s.chars().enumerate() {
        if n == max {
            out.push('…');
            break;
        }
        if (c.is_control() && c != '\n' && c != '\t') || hidden(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// One line of at most `max` characters.
pub fn line(s: &str, max: usize) -> String {
    let s = prose(s);
    let l = s.lines().map(str::trim).find(|l| !l.is_empty());
    exact(l.unwrap_or(""), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_go() {
        for (dirty, want) in [
            ("\u{1b}[31mred\u{1b}[0m", "red"),
            ("a\u{1b}]0;title\u{7}b", "ab"),
            ("a\u{1b}]52;c;aGk=\u{1b}\\b", "ab"),
            ("one\r\n\ttwo\u{8}\u{0}\u{9b}1m", "one\n\ttwo1m"),
            ("end\u{1b}", "end"),
            ("end\u{1b}[", "end"),
        ] {
            assert_eq!(prose(dirty), want, "{dirty:?}");
        }
    }

    #[test]
    fn what_is_hidden_is_shown() {
        assert_eq!(exact("rm\u{202e}x", 99), "rm\\u{202e}x");
        assert_eq!(exact("a\u{1b}[2K\nb", 99), "a\\u{1b}[2K\nb");
        assert_eq!(exact("abcdef", 3), "abc…");
        assert_eq!(line("\n  hi \nthere", 9), "hi");
    }
}
