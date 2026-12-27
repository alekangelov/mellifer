//! Secrets that nothing is assigned to: in sentences, in arguments and in the
//! path of an address.

use super::{Name, digit, is_reference, is_type, name_char, names, quoted, secret};

/// Names that come with a password.
const USERS: [&str; 12] = [
    "admin",
    "administrator",
    "root",
    "sa",
    "postgres",
    "sysadmin",
    "superuser",
    "superadmin",
    "guest",
    "demo",
    "test",
    "user",
];

/// What stands next to them in lists of roles and owners.
const ROLES: [&str; 22] = [
    "editor",
    "viewer",
    "member",
    "owner",
    "moderator",
    "manager",
    "staff",
    "wheel",
    "users",
    "assistant",
    "system",
    "developer",
    "reader",
    "writer",
    "maintainer",
    "author",
    "public",
    "anonymous",
    "daemon",
    "name",
    "email",
    "group",
];

fn is_user(w: &str) -> bool {
    USERS.contains(&&w.to_ascii_lowercase()[..])
}

/// Could be the password that goes with a user.
fn goes_with(w: &str) -> bool {
    w.len() >= 3
        && secret(w).is_none()
        && !is_user(w)
        && !ROLES.contains(&&w.to_ascii_lowercase()[..])
        && !is_type(w)
        && !is_reference(w)
        && !w.contains([' ', '/', '@', '('])
}

// ---------------------------------------------------------------- addresses

/// Addresses that open something for whoever knows them.
pub(super) fn open_address(line: &str) -> bool {
    const PLACES: [&str; 25] = [
        "hooks.slack.com/",
        "discord.com/api/webhooks/",
        "discordapp.com/api/webhooks/",
        "webhook.office.com/",
        "outlook.office.com/webhook/",
        "logic.azure.com",
        "api.telegram.org/bot",
        "hooks.zapier.com/",
        "maker.ifttt.com/",
        "make.com/",
        "integromat.com/",
        "chat.googleapis.com/",
        "open.feishu.cn/open-apis/bot/",
        "open.larksuite.com/open-apis/bot/",
        "qyapi.weixin.qq.com/",
        "oapi.dingtalk.com/",
        "webhook.site/",
        "pipedream.net",
        "hc-ping.com/",
        "ntfy.sh/",
        "hooks.airtable.com/",
        "/webhook/",
        "/webhooks/",
        "/hooks/",
        "/webhookb2/",
    ];
    let ends = |c: char| c.is_whitespace() || "\"'`<>)|".contains(c);
    let known = PLACES.iter().any(|p| {
        line.match_indices(p).any(|(i, _)| {
            let start = line[..i].rfind(ends).map_or(0, |n| n + 1);
            let address = line[start..i].contains("://") || !p.starts_with('/');
            let rest = &line[i + p.len()..];
            let rest = rest.split(ends).next().unwrap_or_default();
            let bare = rest.trim_matches(['/', '.', ',', '*']);
            address && bare.len() >= 6 && !bare.starts_with(['{', '$'])
        })
    });
    // `?sig=…`
    const ASKS: [&str; 12] = [
        "sig",
        "signature",
        "token",
        "key",
        "code",
        "auth",
        "access_token",
        "apikey",
        "api_key",
        "x-amz-signature",
        "x-amz-security-token",
        "x-goog-signature",
    ];
    let asked = line
        .split(ends)
        .filter_map(|w| w.split_once('?'))
        .any(|(_, q)| {
            q.split(['&', ';', '#']).any(|p| {
                p.split_once('=').is_some_and(|(k, v)| {
                    let k = k.to_ascii_lowercase();
                    v.len() >= 6
                        && ASKS.contains(&k.trim_start_matches("amp;"))
                        && !is_reference(v)
                        && !v.starts_with('{')
                })
            })
        });
    // A part of the path that nobody would choose.
    let random = line.match_indices("://").any(|(i, _)| {
        let rest = line[i + 3..].split(ends).next().unwrap_or_default();
        rest.split(['/', '?', '=', '&']).skip(1).any(|p| {
            let n = p.bytes().filter(u8::is_ascii_digit).count();
            let up = p.bytes().any(|b| b.is_ascii_uppercase());
            let low = p.bytes().any(|b| b.is_ascii_lowercase());
            p.len() >= 16 && n >= 2 && up && low && p.chars().all(name_char)
        })
    });
    known || asked || random
}

// ---------------------------------------------------------------- arguments

/// Where the arguments of a call that logs in begin, or of a list with a
/// name like `BASIC`.
pub(super) fn logs_in(line: &str) -> Option<usize> {
    const CALLS: [&str; 20] = [
        "mysqli",
        "pdo",
        "sequelize",
        "connect",
        "login",
        "logon",
        "signin",
        "signup",
        "authenticate",
        "basicauth",
        "httpbasic",
        "setauth",
        "credential",
        "createuser",
        "adduser",
        "registeruser",
        "createadmin",
        "passwordauth",
        "getconnection",
        "createsuperuser",
    ];
    const LISTS: [&str; 9] = [
        "basic", "auth", "login", "logins", "creds", "account", "accounts", "users", "admin",
    ];
    let mut at = 0;
    for w in line.split(|c| !name_char(c)) {
        let end = at + w.len();
        at = end + line[end..].chars().next().map_or(0, char::len_utf8);
        if w.is_empty() {
            continue;
        }
        let low: String = w.chars().filter(|c| !"_-".contains(*c)).collect();
        let low = low.to_ascii_lowercase();
        let rest = line[end..].trim_start();
        let start = line.len() - rest.len() + 1;
        let call = rest.starts_with('(') && !line[..end - w.len()].trim_end().ends_with("fn");
        if call && (low == "auth" || CALLS.iter().any(|c| low.contains(c))) {
            return Some(start);
        }
        let list = LISTS.iter().any(|l| low == *l) || low.ends_with("auth");
        let value = rest.trim_start_matches([':', '=', '>', ' ']);
        if list && value.len() < rest.len() && value.starts_with(['(', '[', '{']) {
            return Some(line.len() - value.len() + 1);
        }
    }
    None
}

/// `login("admin", "letmein")`, `BASIC = ('admin', 'letmein')`
pub(super) fn argument(line: &str) -> bool {
    let word = |v: &str| v.len() >= 3 && !v.contains([' ', '/', '(', '{']) && !is_reference(v);
    let args = logs_in(line).is_some_and(|i| {
        let all: Vec<&str> = quoted(&line[i..]).collect();
        // The first is who, or where.
        all.len() > 1 && all[1..].iter().any(|v| word(v))
    });
    // `"admin", "letmein"`, whoever takes it.
    let all: Vec<&str> = line.split(['"', '\'', '`']).collect();
    let pair = all.windows(3).enumerate().any(|(i, w)| {
        let between = w[1].trim();
        i % 2 == 1
            && is_user(w[0])
            && matches!(between, "," | ":" | "=>" | "=" | "/")
            && goes_with(w[2])
            // `"type": "user", "message": …`
            && !all.get(i + 3).is_some_and(|a| a.trim_start().starts_with(':'))
    });
    args || pair
}

/// Calls that take a key and nothing else: `cookieParser("letmein")`.
pub(super) fn signed(line: &str) -> bool {
    const TAKE: [&str; 14] = [
        "createhmac(",
        "hmac.new(",
        "hmac(",
        "jwt.sign(",
        "jwt.verify(",
        "jwt.encode(",
        "jwt.decode(",
        "cookieparser(",
        "fernet(",
        "openai(",
        "twilio(",
        "sendgrid(",
        "unlock(",
        "wifi.begin(",
    ];
    const HOW: [&str; 10] = [
        "sha256", "sha512", "sha1", "md5", "hs256", "rs256", "hex", "base64", "utf8", "utf-8",
    ];
    // `12345:abcdef`: a bot of Telegram.
    let bot = quoted(line)
        .filter_map(|v| v.split_once(':'))
        .any(|(n, k)| {
            let number = n.len() >= 5 && n.bytes().all(|b| b.is_ascii_digit());
            number && k.len() >= 8 && k.chars().all(name_char)
        });
    let low = line.to_ascii_lowercase();
    let call = TAKE.iter().filter_map(|c| low.find(c)).min();
    bot || call.is_some_and(|i| {
        let mut all = quoted(&low[i..]);
        all.any(|v| v.len() >= 3 && !v.contains(' ') && !HOW.contains(&v) && !is_reference(v))
    })
}

// -------------------------------------------------------------------- prose

/// Words after "the password is" that aren't it.
fn is_said(w: &str) -> bool {
    const SAID: &[&str] = &[
        "a",
        "an",
        "the",
        "in",
        "on",
        "at",
        "of",
        "to",
        "for",
        "from",
        "by",
        "with",
        "as",
        "and",
        "or",
        "not",
        "no",
        "never",
        "always",
        "only",
        "also",
        "now",
        "then",
        "still",
        "already",
        "too",
        "very",
        "one",
        "it",
        "its",
        "that",
        "this",
        "there",
        "here",
        "your",
        "our",
        "their",
        "his",
        "her",
        "what",
        "when",
        "where",
        "if",
        "either",
        "both",
        "all",
        "any",
        "some",
        "new",
        "old",
        "same",
        "wrong",
        "right",
        "correct",
        "incorrect",
        "valid",
        "invalid",
        "empty",
        "missing",
        "optional",
        "mandatory",
        "short",
        "long",
        "weak",
        "strong",
        "safe",
        "unsafe",
        "secret",
        "public",
        "private",
        "set",
        "kept",
        "sent",
        "ok",
        "good",
        "bad",
        "fine",
        "used",
        "read",
        "written",
        "hidden",
        "taken",
        "given",
        "known",
        "gone",
        "stale",
        "unique",
        "random",
    ];
    let w = w.to_ascii_lowercase();
    SAID.contains(&&w[..]) || is_type(&w)
        // `is required`, `is missing`
        || (!digit(&w) && (w.ends_with("ed") || w.ends_with("able") || w.ends_with("ible")))
}

/// A word without the marks around it, if it can be a password.
fn told(w: &str) -> Option<&str> {
    let v = w.trim_matches(|c: char| ".,;:!?\"'`*()[]".contains(c));
    (v.len() >= 3 && !is_said(v) && !is_reference(v)).then_some(v)
}

/// "The password is letmein", "admin / letmein"
pub(super) fn prose(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    let about = [
        "login",
        "log in",
        "logon",
        "sign in",
        "signin",
        "credential",
        "account",
        "user",
        "admin",
        "password",
        "passwort",
        "access",
    ];
    let about = about.iter().any(|a| low.contains(a));
    let is = names(line)
        .filter(|(n, ..)| *n == Name::Sure)
        .any(|(_, _, end)| {
            let rest = line[end..].trim_start_matches(['"', '\'', '`', '*', ')']);
            let mut words = rest.split_whitespace();
            if !rest.starts_with(' ') {
                return false;
            }
            let first = words.next().unwrap_or_default();
            match first.to_ascii_lowercase().as_str() {
                // The first word after it that can be one: "is currently letmein".
                "is" | "was" | "ist" | "=" | "are" | "to" | "es" | "est" => {
                    let w = words.next().unwrap_or_default();
                    let next = words.next();
                    told(w).is_some_and(|v| {
                        // `is read before …` goes on; a password ends the sentence
                        // or doesn't look like a word.
                        next.is_none()
                            || digit(v)
                            || w.len() > v.len()
                            || first != "is" && first != "are"
                            || next.is_some_and(|n| {
                                matches!(n, "and" | "for" | "on" | "at" | "in" | "(")
                            })
                    }) && !line.contains(['{', '(', ';'])
                }
                // `login me password letmein`
                _ => {
                    let code = line.contains(['(', '{', '=', ';', '<']);
                    !code
                        && words.next().is_none()
                        && told(first) == Some(first)
                        && (low.contains("user ")
                            || low.contains("login ")
                            || low.trim_start().starts_with("pass"))
                }
            }
        });
    let words: Vec<&str> = line.split_whitespace().collect();
    let strip = |w: &str| {
        let ok = |c: char| "\"'`*,.;()[]|>".contains(c);
        w.trim_matches(ok).to_string()
    };
    // `admin / letmein`, and anybody's where it says that they are logins
    let logins = ["credential", "log in", "login"]
        .iter()
        .any(|a| low.contains(a));
    let apart = words.windows(3).any(|w| {
        matches!(w[1], "/" | "|" | ":" | "-" | "–" | "—" | "and" | "with")
            && (is_user(&strip(w[0])) || (w[1] == "/" && logins))
            && told(w[2]).is_some_and(goes_with)
            && (matches!(w[1], "/" | "|") || (about && digit(w[2])))
    });
    // `admin/letmein`, `root:letmein`
    let sentence = !line.contains(['{', ';', '<']) && !line.contains("://");
    let joined = words.iter().any(|w| {
        let w = strip(w);
        let w = w.rsplit(['=', '(', '"', '\'']).next().unwrap_or_default();
        let at = |c: char| w.split_once(c).filter(|(u, p)| is_user(u) && goes_with(p));
        let path = |p: &str| p.contains(['.', ':', '/']) && !digit(p);
        at('/').is_some_and(|(_, p)| about && sentence && !path(p) && words.len() > 1)
            || at(':').is_some_and(|(u, p)| {
                !["user", "test"].contains(&u) && !p.starts_with(':') && !p.contains([',', '&'])
            })
    });
    is || apart || joined
}
