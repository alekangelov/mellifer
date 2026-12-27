//! Text for somebody who must not see the user's secrets.

use super::flags::{base64, name_char};

mod blocks;
mod prose;
#[cfg(test)]
mod tests;

/// What takes the place of a line.
pub const HIDDEN: &str = "[this line looks like a password or a key and is left out]";

/// `text` with as many lines, where each that looks like a secret is replaced.
/// This takes far more than the flags do: a line too many costs little here,
/// one too few is a password at another company.
pub fn redact(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let hide = secret_lines(text);
    let all = lines.iter().zip(hide);
    let all: Vec<&str> = all.map(|(l, h)| if h { HIDDEN } else { l }).collect();
    all.join("\n")
}

/// Which lines of `text` that are. A part of a file says less about its lines
/// than the whole of it.
pub fn secret_lines(text: &str) -> Vec<bool> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = blocks::find(&lines);
    let (mut inside, mut before) = (false, false);
    let (mut named, mut listed) = (false, false);
    for (line, hide) in lines.iter().zip(&mut out) {
        let begins = line.contains("-----BEGIN ") && line.contains("PRIVATE KEY");
        let t = line.trim();
        // The last line of a key's body is a short one.
        let rest = (before || inside) && !t.is_empty() && base64(&t.repeat(40));
        let body = base64(t) || rest;
        // Empty lines and headers belong to a key too. One that is only named
        // in code hides no more than its own line.
        inside = begins || (inside && (body || t.is_empty() || t.contains(": ")));
        // In a list of texts, one with several words is one for people.
        let value = (named || (listed && !inner(t).contains(' '))) && holds_value(t);
        *hide = !t.is_empty() && (*hide || inside || body || value || risky(line));
        before = body;
        if !t.is_empty() {
            // `- one` and `"one",` of a list go on.
            let more = value && (t.starts_with("- ") || t.ends_with(','));
            let ends = names_only(t);
            named = ends && !t.ends_with(',');
            listed = ends || more;
        }
    }
    out
}

/// The same for a line of the file at `path` that couldn't be read as a
/// whole: in one with data nobody can tell what the line belongs to.
pub fn secret_without_file(path: &str, line: &str) -> bool {
    let end = path.rsplit_once('.').map_or("", |(_, e)| e);
    match end.to_ascii_lowercase().as_str() {
        "csv" | "tsv" | "sql" => !line.trim().is_empty(),
        "yaml" | "yml" | "json" | "tpl" | "tmpl" => blocks::doubtful(line),
        _ => false,
    }
}

/// What is between the first quotes, or all of it.
fn inner(t: &str) -> &str {
    quoted(t).next().unwrap_or(t.trim_start_matches("- "))
}

fn digit(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
}

fn risky(line: &str) -> bool {
    // A whole program on one line: in pieces that overlap, or it takes minutes.
    const LONG: usize = 1200;
    if line.len() <= LONG {
        return risky_piece(line);
    }
    let edge = |mut i: usize| {
        while !line.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    (0..line.len())
        .step_by(LONG - 300)
        .any(|i| risky_piece(&line[edge(i)..edge((i + LONG).min(line.len()))]))
}

fn risky_piece(line: &str) -> bool {
    line.split(|c| !name_char(c)).any(known)
        || line.split(|c: char| !c.is_ascii_alphanumeric()).any(random)
        || sent(line)
        || in_address(line)
        || assigned(line)
        || in_command(line)
        || prose::open_address(line)
        || prose::argument(line)
        || prose::signed(line)
        || line.split(|c: char| !name_char(c)).any(serial)
        || prose::prose(line)
}

/// A key that says by its start what it is.
fn known(word: &str) -> bool {
    const STARTS: [&str; 37] = [
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "glpat-",
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "rk_test_",
        "whsec_",
        "xoxa-",
        "xoxb-",
        "xoxp-",
        "xoxr-",
        "xoxs-",
        "xapp-",
        "npm_",
        "pypi-",
        "hf_",
        "gsk_",
        "dop_v1_",
        "dckr_pat_",
        "shpat_",
        "lin_api_",
        "ntn_",
        "figd_",
        "ya29",
        "AIza",
        "AKIA",
        "ASIA",
        "SG",
        "sq0",
        "pat-",
        "EAA",
    ];
    let rest = STARTS.iter().find_map(|s| word.strip_prefix(s));
    rest.is_some_and(|r| r.len() >= 12 && digit(r))
        // `{"` in base64: a signed token.
        || (word.starts_with("eyJ") && word.len() >= 20)
}

/// `ABCD-1234-EFGH-5678`: what a licence looks like.
fn serial(word: &str) -> bool {
    let ok = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    let part = |p: &str| p.len() >= 4 && p.bytes().all(ok);
    word.split('-').count() >= 4 && word.split('-').all(part)
}

/// Nobody's word: long, with digits all over it.
fn random(word: &str) -> bool {
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    let mixed = word.bytes().any(|b| b.is_ascii_uppercase())
        && word.bytes().any(|b| b.is_ascii_lowercase());
    digits >= 4 && word.len() >= if mixed { 18 } else { 32 }
}

/// `Authorization: Bearer …`
fn sent(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    // A password after it went through a hash can still be guessed.
    let hashes = [
        "$2a$", "$2b$", "$2y$", "$argon2", "$apr1$", "$pbkdf2", "$scrypt$", "{ssha}",
    ];
    if hashes.iter().any(|h| low.contains(h)) || low.contains("pbkdf2_sha256$") {
        return true;
    }
    // `name:password` in base64
    let coded = ["Basic ", "Bearer "].iter().any(|w| {
        line.split(w).skip(1).any(|v| {
            let v = v
                .split(|c: char| !name_char(c) && c != '=')
                .next()
                .unwrap_or_default();
            v.len() >= 8 && v[1..].bytes().any(|b| b.is_ascii_uppercase())
        })
    });
    if coded {
        return true;
    }
    ["bearer ", "basic "].iter().any(|w| {
        let value = low.split(w).skip(1);
        let mut value = value.filter_map(|v| v.split_whitespace().next());
        value.any(|v| (v.len() >= 8 && digit(v)) || v.len() >= 20)
    })
}

/// `name:password@`, whoever's, and `key@`.
fn in_address(line: &str) -> bool {
    let ends = |c: char| c.is_whitespace() || "\"'`<>".contains(c);
    let with_scheme = line.match_indices("://").any(|(i, _)| {
        let rest = line[i + 3..].split(ends).next().unwrap_or_default();
        // A password can have a `/` in it.
        let Some((who, _)) = rest.rsplit_once('@') else {
            return false;
        };
        match who.split_once(':') {
            Some((_, p)) => !p.is_empty() && !is_reference(p),
            None => who.len() >= 12 && digit(who) && !who.contains('/'),
        }
    });
    // `name:password@tcp(host)`, `name:password@host/base`
    with_scheme
        || line.split(ends).any(|w| {
            w.split_once(':').is_some_and(|(name, rest)| {
                !name.is_empty()
                    && name.chars().all(name_char)
                    && !rest.starts_with(['/', ':'])
                    && rest.rsplit_once('@').is_some_and(|(p, host)| {
                        p.len() >= 3
                            && !is_reference(p)
                            && host.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
                    })
            })
        })
}

/// How sure a name is one of a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Name {
    /// `password`, `MAIL_KEY`
    Sure,
    /// `key`, which is also that of a map or on the keyboard.
    Maybe,
}

/// `MAIL_KEY`, `mailKey` and `mail-key` in words.
fn words(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut low = false;
    for c in name.chars() {
        let between = c == '_' || c == '-';
        if between || (low && c.is_ascii_uppercase()) {
            out.push(String::new());
        }
        low = c.is_ascii_lowercase() || c.is_ascii_digit();
        if let Some(w) = out.last_mut().filter(|_| !between) {
            w.push(c.to_ascii_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn secret(name: &str) -> Option<Name> {
    const ANYWHERE: [&str; 24] = [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "passwort",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "authkey",
        "accountkey",
        "signingkey",
        "encryptionkey",
        "credential",
        "authorization",
        "connectionstring",
        "securestring",
        "mnemonic",
        "seedphrase",
        "recoverycode",
        "kennwort",
        "motdepasse",
        "contrasena",
    ];
    // These need no other word before them.
    const LAST: [&str; 10] = [
        "psk", "pass", "pwd", "pw", "psw", "pswd", "passw", "creds", "cred", "jwt",
    ];
    const LAST_OF_MORE: [&str; 11] = [
        "key",
        "keys",
        "auth",
        "pin",
        "otp",
        "salt",
        "sig",
        "signature",
        "cookie",
        "dsn",
        "seed",
    ];
    const AFTER: [&str; 14] = [
        "hash",
        "digest",
        "prod",
        "production",
        "dev",
        "staging",
        "live",
        "test",
        "old",
        "new",
        "b64",
        "base64",
        "value",
        "string",
    ];
    let together: String = name.chars().filter(|c| !"_-".contains(*c)).collect();
    let together = together.to_ascii_lowercase();
    if ANYWHERE.iter().any(|w| together.contains(w)) {
        return Some(Name::Sure);
    }
    let mut w = words(name);
    let extra = |l: &String| AFTER.contains(&&l[..]) || l.bytes().all(|b| b.is_ascii_digit());
    while w.len() > 1 && w.last().is_some_and(extra) {
        w.pop();
    }
    let last = w.last()?.trim_end_matches(|c: char| c.is_ascii_digit());
    let capitals = !name.contains(|c: char| c.is_ascii_lowercase());
    // `MAILKEY`, `PGPASS`
    let ends = ["key", "pass", "pwd", "pw"];
    if LAST.contains(&last) || (capitals && ends.iter().any(|e| last.ends_with(e))) {
        return Some(Name::Sure);
    }
    LAST_OF_MORE
        .contains(&last)
        .then_some(match w.len() > 1 || capitals {
            true => Name::Sure,
            false => Name::Maybe,
        })
}

/// Every name in `line` that may be one of a secret, and where it is.
fn names(line: &str) -> impl Iterator<Item = (Name, usize, usize)> + '_ {
    let mut at = 0;
    line.split(|c| !name_char(c)).filter_map(move |w| {
        let start = at;
        // What it was split at is one character, of any length.
        at += w.len();
        at += line[at..].chars().next().map_or(0, char::len_utf8);
        Some((secret(w)?, start, start + w.len()))
    })
}

/// Says where a secret is, not what it is: `$DB_PASS`, `${{ secrets.X }}`,
/// `<password>`, `get(…)`. `${DB_PASS:-hunter2}` does say it.
fn is_reference(v: &str) -> bool {
    let v = v.trim().trim_matches(['"', '\'']);
    let name = |s: &str| {
        let ok = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        !s.is_empty() && s.chars().all(ok)
    };
    if let Some(r) = v.strip_prefix("${").filter(|r| !r.starts_with('{')) {
        let r = r.split('}').next().unwrap_or_default();
        return !r.contains(['-', '=']);
    }
    let call = v.split_once('(').is_some_and(|(f, _)| {
        let ok = |c: char| name_char(c) || ".:!<>&*".contains(c);
        !f.is_empty() && !digit(f) && f.chars().all(ok)
    });
    let starts = [
        "$(",
        "{{",
        "process.env",
        "os.environ",
        "import.meta.env",
        "env.",
    ];
    call || v.strip_prefix('$').is_some_and(name)
        || (v.starts_with('%') && name(v.trim_matches('%')))
        || (v.starts_with('<') && v.ends_with('>'))
        || (v.starts_with('{') && v.ends_with('}') && !v.contains(['"', '\'']))
        || starts.iter().any(|s| v.starts_with(s))
}

/// `args.password`, `Token`, `next::token`: code, not a value.
fn is_path(v: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphabetic() || "_.:&*?<>'".contains(c);
    v.chars().all(ok)
}

fn is_type(v: &str) -> bool {
    const TYPES: [&str; 22] = [
        "string",
        "str",
        "bool",
        "boolean",
        "number",
        "int",
        "integer",
        "text",
        "bytes",
        "any",
        "none",
        "null",
        "nil",
        "undefined",
        "true",
        "false",
        "object",
        "optional",
        "required",
        "self",
        "char",
        "varchar",
    ];
    let v = v.trim_start_matches('&').trim_end_matches(['?', '!']);
    TYPES.contains(&&v.to_ascii_lowercase()[..])
}

/// Texts between quotes, without the backslash of `\"`.
fn quoted(s: &str) -> impl Iterator<Item = &str> {
    let parts = s.split(['"', '\'', '`']).skip(1).step_by(2);
    parts.map(|v| v.trim_end_matches('\\'))
}

fn assigned(line: &str) -> bool {
    let any = |s: &str| names(s).any(|(n, from, to)| given(s, n, from, to));
    // `-H "X-Api-Key: …"`, `["PGPASSWORD=…"]`
    any(line) || quoted(line).any(any)
}

/// Whether the name at `start..end` gets a value in this line.
fn given(line: &str, name: Name, start: usize, end: usize) -> bool {
    let (before, word, after) = (&line[..start], &line[start..end], &line[end..]);
    let sure = name == Name::Sure;
    let capitals = !word.contains(|c: char| c.is_ascii_lowercase());
    let spoken = after.trim_start();
    if sure && spoken.len() < after.len() {
        // `PASSWORD 'hunter2'` in SQL.
        if spoken.starts_with(['\'', '"']) {
            return quoted(spoken).next().is_some_and(|v| v.len() >= 3);
        }
        // `--password hunter2`, `-pw hunter2`, `ENV DB_PASS hunter2`
        let first = before.split_whitespace().next().unwrap_or_default();
        let next = spoken.split_whitespace().next().unwrap_or_default();
        let takes = [
            "env",
            "setx",
            "machine",
            "#define",
            "setenv",
            "fastcgi_param",
        ]
        .contains(&&first.to_ascii_lowercase()[..])
            || before.contains(" set ")
            || word.eq_ignore_ascii_case("auth-pass");
        if (word.starts_with('-') || takes)
            && next.len() >= 3
            && !next.starts_with(['-', '=', '<', '|', '`'])
            && !is_reference(next)
        {
            return true;
        }
    }
    let rest = after.trim_start_matches(['"', '\'', '\\', ' ', '\t', ']', ')', '?']);
    // `<password>hunter2</password>`, `<db:password type="x">…`
    let tag = before
        .rsplit_once('<')
        .is_some_and(|(_, t)| t.chars().all(|c| name_char(c) || c == ':'));
    if let Some((_, v)) = after
        .split_once('>')
        .filter(|(_, v)| tag && v.contains("</"))
    {
        let v = v.split("</").next().unwrap_or_default().trim();
        return !v.is_empty() && sure && !is_reference(v);
    }
    // `<add key="ApiToken" value="…"/>`
    let rest = rest.strip_prefix("value").map_or(rest, str::trim_start);
    // `"hunter2" == password`, `password.equals("hunter2")`
    let compared = before.trim_end().ends_with(['=', '('])
        && before.contains(['"', '\''])
        && (before.contains("==") || before.contains("!=") || before.contains(".eq"));
    if sure && compared && quoted(before).any(|v| v.len() >= 3 && !v.contains(' ')) {
        return true;
    }
    // `getenv("DB_PASS") ?: "hunter2"`, `getByLabel("Password").fill("hunter2")`
    let marks = [
        "or(",
        "default(",
        "Default(",
        "default=",
        "default = ",
        "??",
        "||",
        "?:",
        " or ",
        ".fill(",
        ".type(",
        "keys(",
        "Keys(",
        ".set(",
        ".put(",
    ];
    let other = marks.iter().filter_map(|m| after.split_once(m));
    if sure
        && other.into_iter().any(|(_, v)| {
            quoted(v)
                .next()
                .is_some_and(|v| v.len() >= 3 && !v.contains(' ') && !is_reference(v))
        })
    {
        return true;
    }
    let rest = [".equals", ".eq", "!"]
        .iter()
        .find_map(|c| rest.strip_prefix(c))
        .unwrap_or(rest);
    // `auth=("me", "hunter2")`
    if word.eq_ignore_ascii_case("auth") && quoted(rest).count() == 2 && rest.contains(['(', '[']) {
        return true;
    }
    if !rest.starts_with([':', '=', ',', '(', '|']) || rest.starts_with("::") {
        return false;
    }
    // `contains_key("…")` asks for one of a map.
    let map = rest.starts_with('(')
        && !capitals
        && ["_key", "_keys", "Key", "Keys"]
            .iter()
            .any(|k| word.ends_with(k))
        && !["api", "secret", "private", "auth", "access", "set_"]
            .iter()
            .any(|k| word.to_ascii_lowercase().contains(k));
    let name = if map { Name::Maybe } else { name };
    let value = rest[1..].trim_start_matches([':', '=', '>', '~', ' ', '\t']);
    let looked_up = rest.to_ascii_lowercase().contains("env");
    // `b"…"`, `Some("…")`, `String::from("…")`
    let wraps = [
        "Some(",
        "String::from(",
        "new SecretString(",
        "Secret(",
        "SecretString::from(",
    ];
    let bare = wraps.iter().find_map(|w| value.strip_prefix(w));
    let bare = bare.unwrap_or(value).trim_start_matches('\\');
    let quote = ['"', '\'', '`'];
    let direct = bare.starts_with(quote)
        || bare
            .strip_prefix(['b', 'r', 'f', 'u', 'L', '@', '$'])
            .is_some_and(|v| v.starts_with(quote))
        // Not `&'static str`.
        || bare.starts_with("&\"");
    let in_quotes = quoted(rest).enumerate().any(|(i, v)| {
        if v.is_empty() || is_reference(v) || (looked_up && v == v.to_uppercase()) {
            return false;
        }
        let direct = direct && i == 0;
        match name {
            Name::Sure if direct => v.len() >= 3 || capitals,
            Name::Sure => v.len() >= 6 && !v.contains([' ', '$', '{']),
            // `"ctrl-k"` is none.
            Name::Maybe => {
                direct && !v.contains(' ') && (v.len() >= 16 || (v.len() >= 8 && digit(v)))
            }
        }
    });
    if in_quotes {
        return true;
    }
    if !rest.starts_with([':', '=']) || direct {
        return false;
    }
    let cut = |c: char| c.is_whitespace() || ";,&\"'`)".contains(c);
    let one = value.split(cut).next().unwrap_or_default();
    if one.is_empty() || is_reference(value) || is_reference(one) || is_type(one) {
        return false;
    }
    if one.len() >= 8 && digit(one) && !one.contains(['(', '[', '<']) {
        return true;
    }
    // `encryption.key=…`
    let setting = before.ends_with('.') && !line.contains([' ', '(']) && after.starts_with('=');
    if !sure && !setting {
        return false;
    }
    // `PGPASSWORD=abc`, `Password=abc;`, `?token=abc`
    let tight =
        after.starts_with([':', '=']) && !after[1..].starts_with([' ', '\t', '=', ':', '>']);
    if tight && one != word {
        return one.len() >= 3 || capitals;
    }
    // `Test login: me, password: hunter2`
    let said = before
        .trim_start_matches('(')
        .chars()
        .all(|c| c.is_alphanumeric() || " \t,:/#*->|[".contains(c))
        && before.split_whitespace().next().is_none_or(|w| {
            let code = [
                "let", "const", "var", "pub", "if", "return", "type", "fn", "def", "static",
                "export", "val", "mut", "private", "public", "readonly",
            ];
            !code.contains(&w)
        })
        && after.trim_start_matches([']', ' ']).starts_with([':', '=']);
    // A line of settings: nothing before the name, only the value after it.
    let words = ["export", "set", "-", "#", "//", "+"];
    let alone = said
        || before.split_whitespace().all(|w| words.contains(&w))
        || (before.ends_with('.') && !before.trim_start().contains(' '));
    let whole = value.split(" #").next().unwrap_or_default().trim();
    let code = whole.ends_with([',', ';', '{', '(', '[']) || whole.contains(['.', ':']);
    alone
        && !(code && is_path(whole.trim_end_matches([',', ';', '{', ' '])))
        && (!whole.contains(' ') || !whole.contains(['(', '[', '{', '=', ';']))
}

/// Passwords as programs take them.
fn in_command(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    let said = [
        "identified by ",
        "requirepass ",
        "masterauth ",
        "chpasswd",
        "password-stdin",
        "net user ",
        "net use ",
        "| sudo -s",
        "sudo -s <<<",
        "convertto-securestring",
        "identified with",
        "set password for",
        "--from-literal",
        "vault kv put",
        "vault write ",
        "vault login ",
        "secret set ",
        "secrets set ",
        "config:set ",
        "rabbitmqctl add_user",
        "rabbitmqctl change_password",
        "add-generic-password",
        "set-cookie: ",
        "cookie: ",
    ];
    if said.iter().any(|s| low.contains(s)) {
        return true;
    }
    // `htpasswd -nb me hunter2`
    let b = |w: &str| w.starts_with('-') && !w.starts_with("--") && w.contains('b');
    if low.contains("htpasswd ") && low.split_whitespace().any(b) {
        return true;
    }
    // The program, its option, and whether the value may be the next word.
    const TAKES: [(&str, &str, bool); 23] = [
        ("mysql", "-p", false),
        ("mariadb", "-p", false),
        ("sshpass", "-p", true),
        ("mongo", "-p", true),
        ("login", "-p", true),
        ("7z", "-p", false),
        ("zip", "-P", true),
        ("sqlcmd", "-P", true),
        ("bcp", "-P", true),
        ("redis-cli", "-a", true),
        ("ldap", "-w", true),
        ("curl", "-u", true),
        ("curl", "--user", true),
        ("curl", "--proxy-user", true),
        ("wget", "--http-passwd", true),
        ("smbclient", "-U", true),
        ("keytool", "-storepass", true),
        ("openssl", "-k", true),
        ("openssl", "-K", true),
        ("http", "-a", true),
        ("useradd", "-p", true),
        ("usermod", "-p", true),
        ("kinit", "-w", true),
    ];
    if !TAKES.iter().any(|(p, ..)| low.contains(p)) {
        return false;
    }
    let words: Vec<&str> = line
        .split(|c: char| c.is_whitespace() || "\"'`,[]()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    TAKES.iter().any(|(program, option, apart)| {
        let Some(at) = words.iter().position(|w| match *program {
            // Also a part of other words.
            "login" | "http" => w == program,
            _ => w.contains(program),
        }) else {
            return false;
        };
        let after = &words[at + 1..];
        after.iter().enumerate().any(|(i, w)| {
            // `-su name:password`: several options in one.
            let short = option.len() == 2 && w.starts_with('-') && !w.starts_with("--");
            let last = w.get(1..).filter(|l| {
                *program == "curl"
                    && short
                    && l.ends_with('u')
                    && l.chars().all(char::is_alphabetic)
            });
            let v = match w.strip_prefix(option) {
                Some(v) => v,
                None if last.is_some() => "",
                None => return false,
            };
            let v = match v.trim_start_matches('=') {
                "" if *apart => after.get(i + 1).copied().unwrap_or_default(),
                v => v,
            };
            // `-u name:password`; without one it asks.
            let v = match *option {
                "-u" | "--user" | "--proxy-user" => v.split_once(':').map_or("", |(_, p)| p),
                "-a" if *program == "http" => v.split_once(':').map_or("", |(_, p)| p),
                // `openssl req -key file`
                "-k" | "-K" if w.len() > 2 => "",
                _ => v,
            };
            !v.is_empty() && !v.starts_with('-') && !is_reference(v)
        })
    })
}

/// `- name: DB_PASS` and `password =`: the value is in the next line.
fn names_only(whole: &str) -> bool {
    let t = whole;
    let t = t
        .strip_suffix("</key>")
        .map_or(t, |t| t.rsplit('>').next().unwrap_or(t));
    let plist = t.len() < whole.len();
    let bare = t.trim_end_matches(['"', '\'', ' ', ',', ':', '=', '(', '[', '|', '>', '-', '\\']);
    let open = plist || t.ends_with([':', '=', '(', '[', '|', '>', '\\', ',', '-']);
    let low = t.trim_start_matches(['-', '{', ' ', '"']).to_lowercase();
    let label = ["name", "key"].iter().any(|n| low.starts_with(n));
    let last = || names(bare).last();
    (open || label) && last().is_some_and(|(n, _, end)| n == Name::Sure && end == bare.len())
}

/// The line after such a one.
fn holds_value(t: &str) -> bool {
    if let Some(v) = t.strip_prefix("<string>") {
        return !v.starts_with("</");
    }
    // Not `"name": …`, which has its own value, nor a rule under a heading.
    let mut parts = t.split(['"', '\'']);
    let own = t.starts_with(['"', '\''])
        && parts
            .nth(2)
            .is_some_and(|r| r.trim_start().starts_with([':', '=']));
    if own || !t.contains(char::is_alphanumeric) {
        return false;
    }
    let v = t.trim_start_matches(['-', ' ', '"', '\'']);
    let v = match v.strip_prefix("value") {
        Some(v) => v,
        None if t.starts_with(['"', '\'', '`']) => v,
        // A block of text in YAML.
        None if v.len() >= 6
            && !v.contains([' ', ':', '=', '(', ')', '{', '}', '[', '.', '<', ',', ';']) =>
        {
            v
        }
        None => return false,
    };
    let v = v.trim_start_matches(['"', '\'', ':', '=', ' ', '\\']);
    let v = v.trim_end_matches(['"', '\'', ',', ';', ')', '\\']);
    !v.is_empty() && !v.starts_with("From") && !is_reference(v) && !is_type(v)
}
