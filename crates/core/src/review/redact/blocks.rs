//! Lines that are secret because of the lines around them.

use super::{HIDDEN, Name, is_reference, names, quoted, secret};

/// Marks the lines of `lines` that are the content of a secret: what is under
/// `data` in a Kubernetes `Secret`, the rows of a table with a column for
/// passwords, and arguments of a login on lines of their own.
pub(super) fn find(lines: &[&str]) -> Vec<bool> {
    let mut out = vec![false; lines.len()];
    let mut from = 0;
    for i in 0..=lines.len() {
        if i == lines.len() || lines[i].trim() == "---" {
            manifest(&lines[from..i], &mut out[from..i]);
            from = i + 1;
        }
    }
    under_a_name(lines, &mut out);
    sql(lines, &mut out);
    table(lines, &mut out);
    arguments(lines, &mut out);
    out
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// `kind: Secret`, `"kind": "Secret",`
fn is_kind(l: &str) -> bool {
    let bare: String = l.chars().filter(|c| !" \t\"'`-,{".contains(*c)).collect();
    bare.starts_with("kind:Secret") && !bare.starts_with("kind:SecretS")
        || bare.contains("kubernetes_secret")
        || bare.starts_with("secretGenerator:")
}

/// The block that `l` begins, and what it says on the same line.
fn header(l: &str) -> Option<&str> {
    let t = l.trim_start().trim_start_matches(['-', ' ', '"', '\'']);
    let all = [
        "stringData",
        "binaryData",
        "binary_data",
        "data",
        "literals",
    ];
    let rest = all.iter().find_map(|h| t.strip_prefix(h))?;
    let rest = rest.trim_start_matches(['"', '\'', ' ']);
    Some(rest.strip_prefix([':', '='])?.trim())
}

fn manifest(lines: &[&str], out: &mut [bool]) {
    let Some(kind) = lines.iter().position(|l| is_kind(l)) else {
        return;
    };
    let near = indent(lines[kind]);
    // Cut off above: what is further in than `kind` belongs to a block whose
    // first line isn't here.
    for (l, o) in lines[..kind].iter().zip(out.iter_mut()) {
        if !l.trim().is_empty() && indent(l) <= near {
            break;
        }
        *o = !l.trim().is_empty();
    }
    let mut block: Option<usize> = None;
    for (l, o) in lines.iter().zip(out.iter_mut()) {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        // All on one line.
        let low = t.to_ascii_lowercase();
        if is_kind(l) && (low.contains("data\":") || low.contains("data:")) {
            *o = true;
            continue;
        }
        if let Some(at) = block {
            if indent(l) > at || (indent(l) == at && t.starts_with("- ")) {
                *o = true;
                continue;
            }
            block = None;
        }
        if let Some(rest) = header(l) {
            block = Some(indent(l));
            *o = !matches!(rest, "" | "{" | "[" | "|" | "{}" | "|-" | ">");
        }
    }
}

/// The same without the file: `lines` may be from the middle of a manifest,
/// so every value that is further in is taken for one.
pub(super) fn doubtful(line: &str) -> bool {
    let t = line.trim();
    let value = t.split_once(':').map_or(t, |(_, v)| v.trim());
    indent(line) > 0 && !value.is_empty() && !matches!(value, "{" | "[" | "|" | ">" | "}" | "]")
}

/// `credentials:` with a name and a password in each line under it, and the
/// `default` of a Terraform variable.
fn under_a_name(lines: &[&str], out: &mut [bool]) {
    let mut open: Option<(usize, bool)> = None;
    for (l, o) in lines.iter().zip(out) {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        if let Some((at, all)) = open
            && indent(l) > at
        {
            let one = t.split_once(if all { ':' } else { '=' });
            *o = *o
                || one.is_some_and(|(k, v)| {
                    let v = v.trim().trim_end_matches([',', ';']);
                    !matches!(v, "" | "|" | "null" | "\"\"")
                        && !v.ends_with(['{', '(', '['])
                        && !is_reference(v)
                        && !super::is_type(v)
                        && (all || k.trim() == "default")
                });
            continue;
        }
        let name = t.trim_end_matches(['{', ' ', ':', '"', '\'']);
        let word = name.trim_start_matches(['-', ' ', '"', '\'']);
        let plural = ["credentials", "secrets", "passwords", "logins"];
        let low = word.to_ascii_lowercase();
        let all = t[name.len()..].contains(':')
            && plural.iter().any(|p| low.ends_with(p))
            && word.chars().all(super::name_char);
        let variable = t.starts_with("variable \"") && t.ends_with('{') && sure(t);
        open = (all || variable).then(|| (indent(l), all));
    }
}

fn sure(s: &str) -> bool {
    names(s).any(|(n, ..)| n == Name::Sure)
}

/// Rows for a table that has such a column, or is one of users.
fn sql(lines: &[&str], out: &mut [bool]) {
    #[derive(PartialEq)]
    enum At {
        Out,
        /// Whether a column was one for secrets.
        In(bool),
        Copy,
    }
    let mut at = At::Out;
    for (l, o) in lines.iter().zip(out) {
        let low = l.to_ascii_lowercase();
        if at == At::Copy {
            *o = low.trim() != "\\.";
            if !*o {
                at = At::Out;
            }
            continue;
        }
        let begins = low.find("insert into ").or(low.find("replace into "));
        if let Some(i) = begins {
            let table = low[i..].split_whitespace().nth(2).unwrap_or_default();
            let people = ["user", "account", "login", "credential", "admin"];
            let all = !low[i..]
                .split("values")
                .next()
                .unwrap_or_default()
                .contains('(');
            at = At::In(all && people.iter().any(|p| table.contains(p)));
        } else if low.trim_start().starts_with("copy ") && low.contains("from stdin") {
            at = if sure(l) { At::Copy } else { At::Out };
            continue;
        }
        let At::In(secrets) = &mut at else { continue };
        let start = begins.unwrap_or(0);
        let values = low[start..].find("values").map(|i| start + i);
        *secrets |= sure(&l[start..values.unwrap_or(l.len())]);
        let row = &l[values.unwrap_or(start)..];
        *o = *secrets && (values.is_some() || begins.is_none()) && {
            let mut all = quoted(row);
            all.any(|v| !v.is_empty())
        };
        if low
            .trim_end()
            .trim_end_matches(['"', '\'', ')'])
            .ends_with(';')
            || low.trim().is_empty()
        {
            at = At::Out;
        }
    }
}

/// CSV and Markdown with a column for passwords.
fn table(lines: &[&str], out: &mut [bool]) {
    let mut open: Option<(char, usize)> = None;
    for (l, o) in lines.iter().zip(out) {
        let t = l.trim().trim_matches('|');
        if let Some((sep, n)) = open
            && t.matches(sep).count() >= n
            && !t.ends_with(sep)
        {
            let rule = t.chars().all(|c| "-:| ".contains(c));
            *o = !rule;
            continue;
        }
        open = [',', ';', '|', '\t'].into_iter().find_map(|sep| {
            let cells: Vec<&str> = t.split(sep).collect();
            let cell = |c: &&str| {
                let c = c.trim().trim_matches(['"', '`', '*']);
                let ok = |c: char| c.is_alphanumeric() || "_- /".contains(c);
                !c.is_empty() && c.chars().all(ok) && c.split_whitespace().count() <= 3
            };
            let has = |c: &&str| {
                let c = c.trim().trim_matches(['"', '`', '*']).replace(' ', "_");
                secret(&c) == Some(Name::Sure)
            };
            (cells.len() > 1 && cells.iter().all(cell) && cells.iter().any(has))
                .then(|| (sep, cells.len() - 1))
        });
    }
}

/// `login(` with each argument on its own line.
fn arguments(lines: &[&str], out: &mut [bool]) {
    let mut open = false;
    for (l, o) in lines.iter().zip(out) {
        let t = l.trim();
        if open {
            let v = quoted(t).next();
            let only = t.trim_end_matches(',').ends_with(['"', '\'', '`']);
            *o = only && v.is_some_and(|v| v.len() >= 3 && !v.contains("://") && !is_reference(v));
            open = !t.starts_with([')', ']', '}']) && !t.ends_with([';', '{', '}']) && t != HIDDEN;
            continue;
        }
        open = t.ends_with(['(', '[', ',']) && super::prose::logs_in(t).is_some();
    }
}
