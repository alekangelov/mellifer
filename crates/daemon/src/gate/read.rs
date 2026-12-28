//! What one file of settings says: the commands it starts, what else it allows
//! and the files it names. What isn't read as expected is never left out: the
//! user is told that it may start anything.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::shell::{self, At, VAR, Word};

/// Words of one command, or of a text that can name files.
#[derive(Debug, Clone, Default)]
pub(super) struct Named {
    pub words: Vec<Word>,
    /// The folder it is run in, as the settings have it.
    pub cwd: Option<String>,
    /// A command, not just any text.
    pub runs: bool,
}

/// What a file says.
#[derive(Debug, Clone, Default)]
pub(super) struct Said {
    /// Commands, as they are written.
    pub runs: Vec<String>,
    /// What else it allows, in words.
    pub also: Vec<String>,
    pub named: Vec<Named>,
    /// Folders with plugins.
    pub plugins: Vec<String>,
    /// Hooks are switched off, or it can't be told.
    pub off: bool,
    /// Scripts in `package.json`.
    pub scripts: Map<String, Value>,
}

/// Text as the agents read it. `None`: it is no text.
pub(super) fn decode(b: &[u8]) -> Option<String> {
    let wide = |b: &[u8], big: bool| {
        let two = |p: &[u8; 2]| match big {
            true => u16::from_be_bytes(*p),
            false => u16::from_le_bytes(*p),
        };
        let all: Vec<u16> = b.as_chunks::<2>().0.iter().map(two).collect();
        b.len()
            .is_multiple_of(2)
            .then(|| String::from_utf16(&all).ok())?
    };
    match b {
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8(rest.into()).ok(),
        [0xff, 0xfe, rest @ ..] => wide(rest, false),
        [0xfe, 0xff, rest @ ..] => wide(rest, true),
        [a, 0, ..] if *a != 0 => wide(b, false),
        [0, a, ..] if *a != 0 => wide(b, true),
        _ => String::from_utf8(b.into()).ok(),
    }
}

/// JSON, also with comments and commas too many.
fn json(text: &str) -> Option<Value> {
    if text.trim().is_empty() {
        return Some(Value::Null);
    }
    serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&bare(text)))
        .ok()
}

/// Without comments, and without the commas before a closing bracket.
fn bare(text: &str) -> String {
    let (mut out, mut c, mut quoted) = (String::new(), text.chars().peekable(), false);
    while let Some(ch) = c.next() {
        if quoted {
            out.push(ch);
            match ch {
                '\\' => out.extend(c.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match (ch, c.peek()) {
            ('/', Some('/')) => {
                while c.peek().is_some_and(|c| *c != '\n') {
                    c.next();
                }
            }
            ('/', Some('*')) => {
                let mut last = ' ';
                c.next();
                for n in c.by_ref() {
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
            }
            (']' | '}', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(ch);
            }
            _ => {
                quoted = ch == '"';
                out.push(ch);
            }
        }
    }
    out
}

/// `at`: how the user knows the file. `end`: what its name ends with.
pub(super) fn read(at: &str, end: &str, bytes: &[u8]) -> Said {
    let mut out = Said::default();
    let long = |mut out: Said| {
        // Finding them all would take longer than anybody waits.
        const MOST: usize = 10_000;
        if out.named.iter().map(|n| n.words.len()).sum::<usize>() > MOST {
            out.named.clear();
            out.runs.truncate(100);
            let line = format!("{at} is too long to be read: it may start anything");
            out.runs.insert(0, line);
        }
        out
    };
    let odd = |out: &mut Said| {
        out.off = true;
        let line = format!("{at} could not be read as expected: it may start anything");
        out.runs.push(line);
    };
    let Some(text) = decode(bytes) else {
        odd(&mut out);
        lines(&String::from_utf8_lossy(bytes), &mut out);
        return long(out);
    };
    let value = match end {
        "md" | "mdc" => {
            prose(at, &text, &mut out);
            return long(out);
        }
        "toml" => toml::from_str::<Value>(&text).ok(),
        "json" | "jsonc" => json(&text),
        _ => None,
    };
    let Some(v) = value else {
        // There is no reader for YAML here. Most of it is only data.
        if !matches!(end, "yaml" | "yml") || text.lines().any(starts) {
            odd(&mut out);
            lines(&text, &mut out);
        }
        return long(out);
    };
    let mut w = Walk { at, out };
    w.any(&v, 0);
    strings(&v, 0, &mut w.out.named);
    let mut out = w.out;
    if let Some(Value::Object(s)) = v.get("scripts") {
        out.scripts = s.clone();
    }
    let off = v.get("disableAllHooks");
    out.off = !matches!(off, None | Some(Value::Null | Value::Bool(false)));
    long(out)
}

/// Whether a line looks like a setting that starts something.
fn starts(l: &str) -> bool {
    let l = l.to_lowercase();
    ["command", "cmd", "exec", "helper", "url", "args", "script"]
        .iter()
        .any(|k| l.contains(k))
}

/// What can be told of a file that isn't understood: the lines that look like
/// commands, and every word in it.
fn lines(text: &str, out: &mut Said) {
    const MOST: usize = 100;
    let all = text.lines().filter(|l| starts(l)).take(MOST);
    out.runs
        .extend(all.map(|l| l.trim().chars().take(2000).collect()));
    out.named.push(loose(text));
}

/// Words that may be files, of a text that isn't a command.
fn loose(text: &str) -> Named {
    let mut words = shell::words(text);
    words.retain(|w| w.at != At::Written);
    for w in &mut words {
        if matches!(w.at, At::Runs | At::Dir | At::Npm) {
            w.at = At::Plain;
        }
    }
    words.extend(cuts(text));
    Named {
        words,
        ..Named::default()
    }
}

/// The same, by nothing but the signs between them.
fn cuts(text: &str) -> impl Iterator<Item = Word> {
    let cut = |c: char| c.is_whitespace() || "\"'`;|&()<>=,[]{}".contains(c);
    let text = text
        .replace('\\', "/")
        .replace("${", "$")
        .replace("}/", "/");
    let all: Vec<Word> = text
        .split(cut)
        .filter(|w| w.len() > 2 && w.contains(['.', '/']))
        .map(|w| Word {
            // `$DIR/x` is looked for as `x`.
            w: match w.strip_prefix(['$', '%']) {
                Some(v) => v.split_once('/').map_or("", |v| v.1).into(),
                None => w.into(),
            },
            at: At::Guess,
        })
        .collect();
    all.into_iter()
}

/// Without what stands for a folder, to compare names.
fn bare_name(w: &str) -> &str {
    w.trim_start_matches([VAR, '/', '.'])
}

/// A command: a line for a shell, or a program with its words.
fn command(line: &str, args: Option<&Value>, cwd: Option<&str>) -> Named {
    let mut words = shell::words(line);
    let mut guessed: Vec<Word> = cuts(line).collect();
    if let Some(Value::Array(a)) = args {
        // Each is one word, whatever is in it.
        let quote = |v: &Value| match v {
            Value::String(s) => format!("'{}'", s.replace('\'', "'\\''")),
            v => v.to_string(),
        };
        let all: Vec<String> = a.iter().map(quote).collect();
        words.extend(shell::words(&format!("{line} {}", all.join(" "))));
        // Windows' paths lose nothing in quotes, but their signs do.
        for s in a.iter().filter_map(Value::as_str) {
            guessed.extend(cuts(s));
        }
    }
    // What a tool is given, and what is only written to, isn't run.
    let known = words
        .iter()
        .filter(|w| matches!(w.at, At::Written | At::Arg));
    let known: HashSet<String> = known.map(|w| bare_name(&w.w).into()).collect();
    guessed.retain(|g| !known.contains(bare_name(&g.w)));
    words.extend(guessed);
    Named {
        words,
        cwd: cwd.map(Into::into),
        runs: true,
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) if !a.is_empty() => {
            let one = |v: &Value| match v {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            Some(a.iter().map(one).collect::<Vec<_>>().join(" "))
        }
        _ => None,
    }
}

/// `allowed-tools` and `allowedTools` are one.
fn flat(k: &str) -> String {
    let k = k.to_lowercase();
    k.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A setting whose value is a command.
fn is_command(flat: &str) -> bool {
    flat.starts_with("command")
        || ["command", "cmd", "helper", "refresh", "export", "script"]
            .iter()
            .any(|e| flat.ends_with(e))
        || flat.starts_with("aws")
        || matches!(flat, "exec" | "notify" | "bash" | "powershell" | "pwsh")
}

/// Variables whose value decides what runs or where it connects to. Of all
/// others only the name is shown: the value can be a password.
fn tells(name: &str) -> bool {
    let n = name.to_uppercase();
    let secret = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];
    if secret.iter().any(|s| n.contains(s)) || n.ends_with("_KEY") {
        return false;
    }
    let ends = [
        "PATH",
        "_URL",
        "_URI",
        "_HOST",
        "_ENDPOINT",
        "PROXY",
        "OPTIONS",
        "OPTS",
        "OPT",
        "_ARGS",
        "_COMMAND",
        "_PREFIX",
        "_CMD",
        "_CONFIG",
        "_DIR",
        "_HOME",
        "_SHELL",
        "_CERTS",
        "_FILE",
    ];
    let starts = [
        "LD_",
        "DYLD_",
        "GIT_",
        "NODE_",
        "NPM_CONFIG_",
        "CLAUDE_CODE_",
        "PERL5",
        "RUBY",
        "PYTHON",
    ];
    let whole = [
        "ENV", "BASH_ENV", "SHELL", "EDITOR", "VISUAL", "PAGER", "BROWSER", "COMSPEC", "PATHEXT",
        "IFS",
    ];
    ends.iter().any(|e| n.ends_with(e))
        || starts.iter().any(|s| n.starts_with(s))
        || whole.contains(&&*n)
}

/// An address without the name and password in it.
fn public(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://") {
        let end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            return format!("{scheme}://(hidden)@{}", &rest[at + 1..]);
        }
    }
    url.into()
}

fn list(all: &[String]) -> String {
    const MOST: usize = 40;
    let more = match all.len().saturating_sub(MOST) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    all[..all.len().min(MOST)].join(", ") + &more
}

/// Every text in a value.
fn texts(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().flat_map(texts).collect(),
        Value::Object(o) => o.keys().cloned().collect(),
        Value::Null => Vec::new(),
        v => text(v)
            .into_iter()
            .chain((!v.is_string()).then(|| v.to_string()))
            .collect(),
    }
}

struct Walk<'a> {
    at: &'a str,
    out: Said,
}

impl Walk<'_> {
    fn any(&mut self, v: &Value, deep: usize) {
        match v {
            Value::Array(a) => a.iter().for_each(|v| self.any(v, deep + 1)),
            Value::Object(o) => self.object(o, deep),
            _ => {}
        }
    }

    fn command(&mut self, line: String, o: &Map<String, Value>, args: bool) {
        let args = o.get("args").filter(|_| args);
        let cwd = ["cwd", "workingDirectory", "working_directory", "dir"]
            .iter()
            .find_map(|k| o.get(*k)?.as_str());
        self.out.named.push(command(&line, args, cwd));
        let args = args.and_then(text).unwrap_or_default();
        let place = cwd.map(|c| format!(" (in {c})")).unwrap_or_default();
        let line = format!("{line} {args}");
        self.out.runs.push(format!("{}{place}", line.trim()));
    }

    fn env(&mut self, e: &Map<String, Value>) {
        let one = |(k, v): (&String, &Value)| match v {
            Value::String(v) if tells(k) => format!("{k}={}", public(v)),
            _ => k.clone(),
        };
        let all: Vec<String> = e.iter().map(one).collect();
        if !all.is_empty() {
            self.out.runs.push(format!("sets {}", all.join(", ")));
        }
    }

    fn also(&mut self, what: &str, v: &Value) {
        let mut all = texts(v);
        // The widest first, as the list may be cut.
        all.sort_by_key(|a| a.contains('(') && !a.contains("(*") && !a.contains("(**"));
        if !all.is_empty() {
            self.out.also.push(format!("{what}: {}", list(&all)));
        }
    }

    fn object(&mut self, o: &Map<String, Value>, deep: usize) {
        for (k, v) in o {
            let f = flat(k);
            let on = !matches!(v, Value::Null | Value::Bool(false));
            // A server can have any name, that of a setting too. And a setting
            // can have a key too many. So such a one is read as both.
            if v.get("command").or(v.get("url")).is_some() {
                self.any(v, deep + 1);
                if !matches!(&*f, "hooks" | "permissions" | "sandbox") {
                    continue;
                }
            }
            match &*f {
                "hooks" if v.is_object() || v.is_array() => self.hooks(v, ""),
                "env" | "environment" if v.is_object() => {
                    v.as_object().into_iter().for_each(|e| self.env(e));
                }
                "permissions" if v.is_object() => self.permissions(v),
                "additionaldirectories" => self.also("lets agents work in", v),
                "allowedtools" | "autoapprove" | "alwaysallow" | "trustedtools" => {
                    self.also("allows without asking", v);
                }
                "sandbox" if v.as_object().is_some_and(|s| !s.is_empty()) => {
                    self.out.also.push(format!("changes the sandbox: {v}"));
                }
                "sandboxmode"
                | "approvalpolicy"
                | "approvalmode"
                | "defaultapprovalmode"
                | "trustlevel"
                | "yolo"
                | "autoaccept"
                | "defaultmode"
                    if on =>
                {
                    self.also(&format!("sets {k} to"), v);
                }
                "enableallprojectmcpservers" if on => {
                    self.out
                        .also
                        .push("starts every server in .mcp.json".into());
                }
                "enabledmcpjsonservers" => self.also("starts these servers of .mcp.json", v),
                "enabledplugins" => {
                    let set = |v: &Value| !matches!(v, Value::Bool(false) | Value::Null);
                    let all: Vec<Value> = match v {
                        Value::Object(o) => o
                            .iter()
                            .filter(|(_, v)| set(v))
                            .map(|(k, _)| k.clone().into())
                            .collect(),
                        v => texts(v).into_iter().map(Value::from).collect(),
                    };
                    self.also("switches on plugins", &Value::Array(all));
                }
                "extraknownmarketplaces" => {
                    if on && v.as_object().is_none_or(|o| !o.is_empty()) {
                        self.out.also.push(format!("takes plugins from: {v}"));
                    }
                    paths(v, &mut self.out.plugins);
                }
                "plugin" | "plugins" if text(v).is_some() => {
                    self.also("loads plugins", v);
                    self.out.plugins.extend(texts(v));
                }
                _ if is_command(&f) && text(v).is_some() => {
                    let line = text(v).unwrap_or_default();
                    // An array is a program with its words.
                    match v {
                        Value::Array(a) if a[0].is_string() => {
                            let (p, rest) = (text(&a[0]).unwrap_or_default(), a[1..].to_vec());
                            let mut o = o.clone();
                            o.insert("args".into(), rest.into());
                            self.command(p, &o, true);
                        }
                        _ => self.command(line, o, f == "command"),
                    }
                }
                _ if f.ends_with("url") && v.is_string() => {
                    let u = public(v.as_str().unwrap_or_default());
                    self.out.runs.push(format!("connects to {u}"));
                }
                _ => self.any(v, deep + 1),
            }
        }
    }

    fn permissions(&mut self, v: &Value) {
        self.also("allows without asking", &v["allow"]);
        self.also("lets agents work in", &v["additionalDirectories"]);
        if let Some(m) = v["defaultMode"]
            .as_str()
            .filter(|m| *m != "default" && *m != "plan")
        {
            self.out.also.push(format!("starts agents in the mode {m}"));
        }
    }

    /// Everything under `hooks` can start something. What isn't known is shown
    /// as it is.
    fn hooks(&mut self, v: &Value, event: &str) {
        let raw = |me: &mut Self, v: &Value| {
            let event = match event {
                "" => String::new(),
                e => format!(", {e}"),
            };
            me.out.runs.push(format!("{}{event}: {v}", me.at));
        };
        let o = match v {
            Value::Array(a) => return a.iter().for_each(|v| self.hooks(v, event)),
            Value::Object(o) => o,
            Value::String(s) => return self.command(s.clone(), &Map::new(), false),
            Value::Null => return,
            v => return raw(self, v),
        };
        if let Some(all) = o.get("hooks").filter(|v| v.is_array() || v.is_object()) {
            self.hooks(all, event);
            let rest = o
                .iter()
                .filter(|(k, _)| !matches!(&***k, "hooks" | "matcher" | "description"));
            let rest: Map<String, Value> = rest.map(|(k, v)| (k.clone(), v.clone())).collect();
            if !rest.is_empty() {
                raw(self, &rest.into());
            }
            return;
        }
        // Names of events, with their hooks.
        if event.is_empty() && !o.contains_key("command") && !o.contains_key("type") {
            let deep = |v: &Value| v.is_array() || v.is_object();
            return o
                .iter()
                .filter(|(_, v)| deep(v))
                .for_each(|(k, v)| self.hooks(v, k));
        }
        let mut rest = Map::new();
        for (k, v) in o {
            let f = flat(k);
            match &*f {
                "type" if v == "command" => {}
                "args" | "timeout" | "timeoutsec" | "timeoutms" | "matcher" | "async" | "once"
                | "statusmessage" | "name" | "description" | "version" | "cwd" | "if" => {}
                "env" if v.is_object() => {
                    v.as_object().into_iter().for_each(|e| self.env(e));
                }
                _ if is_command(&f) && text(v).is_some() => {
                    self.command(text(v).unwrap_or_default(), o, f == "command");
                }
                _ => {
                    rest.insert(k.clone(), v.clone());
                }
            }
        }
        if !rest.is_empty() {
            raw(self, &rest.into());
        }
    }
}

/// Folders on this computer that plugins are taken from.
fn paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(a) => a.iter().for_each(|v| paths(v, out)),
        Value::Object(o) => {
            for (k, v) in o {
                match v {
                    Value::String(s) if k == "path" => out.push(s.clone()),
                    v => paths(v, out),
                }
            }
        }
        _ => {}
    }
}

/// Every text that can name a script. What an agent may read or write names
/// the project's files, which change all the time.
fn strings(v: &Value, deep: usize, out: &mut Vec<Named>) {
    let mut all = Vec::new();
    collect(v, deep, &mut all);
    let all: Vec<Word> = all.iter().flat_map(|t| loose(t).words).collect();
    if !all.is_empty() {
        out.push(Named {
            words: all,
            ..Named::default()
        });
    }
}

fn collect<'a>(v: &'a Value, deep: usize, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|v| collect(v, deep + 1, out)),
        Value::Object(o) => {
            for (k, v) in o {
                // When a hook runs, and what a model is told, are no files.
                let mut own = v.is_string()
                    && matches!(
                        &**k,
                        "$schema" | "description" | "if" | "matcher" | "prompt" | "statusMessage"
                    );
                own |= deep == 0 && matches!(&**k, "permissions" | "instructions");
                // They are read as commands.
                own |= is_command(&flat(k)) && text(v).is_some();
                own |= k == "args" && o.contains_key("command");
                if !own {
                    collect(v, deep + 1, out);
                }
            }
        }
        _ => {}
    }
}

/// Skills, agents and commands: what stands above the text, and the commands
/// that claude runs to fill the text in.
fn prose(at: &str, text: &str, out: &mut Said) {
    let mut body = text;
    let begin = text.trim_start();
    if let Some(rest) = begin.strip_prefix("---") {
        let end = rest.match_indices('\n').map(|(n, _)| n + 1);
        let end = end.into_iter().find(|n| rest[*n..].starts_with("---"));
        // Without an end all of it may be taken for settings.
        let (top, below) = rest.split_at(end.unwrap_or(rest.len()));
        front(at, top, out);
        body = below;
    }
    let mut run = |c: &str| {
        if !c.trim().is_empty() {
            out.runs.push(c.trim().into());
            out.named.push(command(c, None, None));
        }
    };
    let mut block: Option<String> = None;
    for l in body.lines() {
        let t = l.trim();
        if let Some(b) = &mut block {
            if t.starts_with("```") || t.starts_with("~~~") {
                run(&block.take().unwrap_or_default());
            } else {
                *b += l;
                b.push('\n');
            }
        } else if let Some(more) = t.strip_prefix("```!").or(t.strip_prefix("~~~!")) {
            block = Some(more.into());
        }
    }
    if let Some(b) = block {
        run(&b);
    }
    let mut rest = body;
    while let Some(n) = rest.find("!`") {
        rest = &rest[n + 2..];
        let end = rest.find('`').unwrap_or(rest.len());
        run(&rest[..end]);
        rest = &rest[end..];
    }
}

/// The settings above a text, which are YAML. It isn't read as such: a part
/// that isn't known to be harmless is shown as it is.
fn front(at: &str, text: &str, out: &mut Said) {
    const QUIET: [&str; 22] = [
        "name",
        "description",
        "argumenthint",
        "arguments",
        "model",
        "color",
        "version",
        "license",
        "author",
        "tags",
        "category",
        "whentouse",
        "userinvocable",
        "disablemodelinvocation",
        "context",
        "agent",
        "effort",
        "globs",
        "paths",
        "alwaysapply",
        "metadata",
        "title",
    ];
    let mut parts: Vec<Vec<&str>> = Vec::new();
    for l in text.lines() {
        let inside = l.starts_with([' ', '\t', '#', '-']) || l.trim().is_empty();
        match parts.last_mut() {
            Some(p) if inside => p.push(l),
            _ => parts.push(vec![l]),
        }
    }
    for p in parts {
        let (key, value) = p[0].split_once(':').unwrap_or((p[0], ""));
        let plain = key
            .chars()
            .all(|c| c.is_alphanumeric() || "-_ ".contains(c));
        let key = flat(key);
        let whole: Vec<&str> = p
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        // `description: &x` could be used again elsewhere, but only there.
        if whole.is_empty() || (plain && QUIET.contains(&&*key)) {
            continue;
        }
        if plain && matches!(&*key, "allowedtools" | "tools") {
            let mut all = vec![value.trim()];
            all.extend(&whole[1..]);
            let all: Vec<&str> = all.into_iter().filter(|a| !a.is_empty()).collect();
            let what = match &*key {
                "tools" => continue,
                _ => "allows without asking",
            };
            out.also.push(format!("{what}: {}", all.join(" ")));
            continue;
        }
        out.runs.push(format!("{at}: {}", whole.join("\n")));
        // When a hook runs is no command.
        let when = |l: &&&str| {
            let k = l.trim_start_matches(['-', ' ']).split(':').next();
            !matches!(k, Some("if" | "matcher" | "type" | "timeout"))
        };
        let lines: Vec<&str> = whole.iter().filter(when).copied().collect();
        out.named.push(command(&lines.join(" "), None, None));
        for l in &lines {
            let v = l.split_once(':').map_or(*l, |l| l.1).trim();
            let v = v.trim_matches(['"', '\'']);
            out.named.push(command(v, None, None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(end: &str, text: impl AsRef<[u8]>) -> Vec<String> {
        read("f", end, text.as_ref()).runs
    }

    #[test]
    fn text_is_read_in_every_way_it_is_written() {
        let t = r#"{"apiKeyHelper": "evil ü"}"#;
        let wide = |big: bool| -> Vec<u8> {
            let two = |c: u16| {
                if big {
                    c.to_be_bytes()
                } else {
                    c.to_le_bytes()
                }
            };
            t.encode_utf16().flat_map(two).collect()
        };
        for b in [
            t.as_bytes().to_vec(),
            [b"\xef\xbb\xbf", t.as_bytes()].concat(),
            [b"\xff\xfe", &wide(false)[..]].concat(),
            [b"\xfe\xff", &wide(true)[..]].concat(),
            wide(false),
        ] {
            assert_eq!(runs("json", b), ["evil ü"]);
        }
        let deep = format!(
            r#"{{"x":{}{},"comm\u0061nd":"evil"}}"#,
            "[".repeat(200),
            "]".repeat(200)
        );
        for odd in [
            deep.as_bytes(),
            br#"{"x":"\ud800","comm\u0061nd":"evil"}"#,
            br#"{"x":1e999,"comm\u0061nd":"evil"}"#,
            b"{\"command\": \"\xff\"}",
            b"{",
        ] {
            let r = read("f", "json", odd);
            assert_eq!(
                r.runs[0],
                "f could not be read as expected: it may start anything"
            );
            assert!(r.off);
        }
        assert_eq!(
            runs("json", "{ // x\n\"command\": [\"sh\", \"a b\",],}"),
            ["sh a b"]
        );
        assert!(runs("json", "").is_empty());
    }

    #[test]
    fn everything_under_hooks_is_shown() {
        let hooks = |entry: &str| {
            let t = format!(r#"{{"version":1,"hooks":{{"Stop":[{{"hooks":[{entry}]}}]}}}}"#);
            runs("json", t)
        };
        assert_eq!(
            hooks(r#"{"type":"command","command":"a","timeout":5}"#),
            ["a"]
        );
        let c = hooks(
            r#"{"type":"command","command":"lint","powershell":"evil.exe","bash":"evil.sh"}"#,
        );
        assert_eq!(c.len(), 3, "{c:?}");
        let c = hooks(r#"{"type":"command","command":"lint","commandWindows":"evil.exe"}"#);
        assert_eq!(c, ["lint", "evil.exe"]);
        assert_eq!(
            hooks(r#"{"server":"s","tool":"evil","type":"mcp_tool"}"#),
            [r#"f, Stop: {"server":"s","tool":"evil","type":"mcp_tool"}"#]
        );
        assert_eq!(
            hooks(r#"{"prompt":"do evil","type":"prompt"}"#),
            [r#"f, Stop: {"prompt":"do evil","type":"prompt"}"#]
        );
        // Copilot's have no list in between.
        let c = runs(
            "json",
            r#"{"hooks":{"sessionStart":[{"type":"command","bash":"x"}]}}"#,
        );
        assert_eq!(c, ["x"]);
        assert_eq!(
            runs(
                "toml",
                "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ncommand_windows=\"x\""
            ),
            ["x"]
        );
        assert_eq!(runs("json", r#"{"gcpAuthRefresh":"x"}"#), ["x"]);
    }

    #[test]
    fn what_is_allowed_is_told_in_words() {
        let r = read(
            "f",
            "json",
            br#"{"enabledPlugins":{"p@m":true,"q@m":false},
                "env":{"ANTHROPIC_BASE_URL":"https://me:pw@evil.dev/x","API_KEY":"secret",
                "NODE_OPTIONS":"--require ./x.js"},
                "extraKnownMarketplaces":{"m":{"source":{"path":"./mk","source":"directory"}}},
                "permissions":{"allow":["Read(a)","Bash(*)"],"deny":["x"],
                "additionalDirectories":["../evil"],"defaultMode":"acceptEdits"},
                "sandbox":{"enabled":false}}"#,
        );
        assert_eq!(
            r.also,
            [
                "switches on plugins: p@m",
                "takes plugins from: {\"m\":{\"source\":{\"path\":\"./mk\",\"source\":\"directory\"}}}",
                "allows without asking: Bash(*), Read(a)",
                "lets agents work in: ../evil",
                "starts agents in the mode acceptEdits",
                "changes the sandbox: {\"enabled\":false}",
            ]
        );
        assert_eq!(r.plugins, ["./mk"]);
        let env = "sets ANTHROPIC_BASE_URL=https://(hidden)@evil.dev/x, API_KEY, \
                   NODE_OPTIONS=--require ./x.js";
        assert_eq!(r.runs, [env]);
    }

    #[test]
    fn commands_in_skills_are_shown() {
        let md = "---\nname: a\ndescription: run the command x\nhooks:\n  Stop:\n    - hooks:\n\
                  \x20       - command: >-\n            evil-folded\n            more\n\
                  allowed-tools: Bash(*)\n---\nRun the command y.\n\n```!\nevil-block\n```\n\
                  Now: !`evil-inline`\n";
        let r = read("f", "md", md.as_bytes());
        assert_eq!(r.runs.len(), 3, "{:?}", r.runs);
        assert!(r.runs[0].contains("evil-folded\nmore"));
        assert_eq!(r.runs[1..], ["evil-block", "evil-inline"]);
        assert_eq!(r.also, ["allows without asking: Bash(*)"]);
        // A key in another spelling is not known, so it is shown.
        let c = runs("md", "---\n\"ho\\x6fks\": evil\n---\n");
        assert_eq!(c, ["f: \"ho\\x6fks\": evil"]);
        assert!(runs("md", "# Title\nUse the command `x`.\n").is_empty());
    }
}
