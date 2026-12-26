//! What a phone gets to see, as text and rules: which addresses the service
//! may listen on, how a pairing code reads, and agent text as safe HTML.
//!
//! Agent text is not trusted. Everything that ends up in a page goes through
//! [`esc`], and [`markdown`] knows no raw HTML, no images and no links but
//! `https://` ones.

use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---- addresses ----

/// How a phone reaches this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// The user's own Tailscale network: encrypted between their devices.
    Tailscale,
    /// The local network. Whoever is on it can read along.
    Lan,
    /// This computer only, for trying it out.
    Here,
}

impl Way {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tailscale => "tailscale",
            Self::Lan => "lan",
            Self::Here => "here",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Tailscale, Self::Lan, Self::Here]
            .into_iter()
            .find(|w| w.as_str() == s)
    }

    /// May a computer with this address connect? A router that passes a port
    /// on from the internet shows itself by the sender's public address.
    pub fn takes(self, peer: IpAddr) -> bool {
        let peer = match peer {
            IpAddr::V4(a) => a,
            IpAddr::V6(a) => match a.to_ipv4_mapped() {
                Some(a) => a,
                None => return false,
            },
        };
        match self {
            Self::Tailscale => shared(peer),
            Self::Lan => peer.is_private(),
            Self::Here => peer.is_loopback(),
        }
    }
}

/// An address of this computer that a phone could use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub ip: Ipv4Addr,
    pub way: Way,
    /// The network adapter's name.
    pub name: String,
}

/// 100.64.0.0/10, where Tailscale's addresses are. Some internet providers
/// use it too, so this alone doesn't make an address Tailscale's.
fn shared(a: Ipv4Addr) -> bool {
    let [x, y, ..] = a.octets();
    x == 100 && (64..128).contains(&y)
}

/// The addresses among this computer's that may be offered, Tailscale first:
/// each with its adapter's name, and whether that is real Ethernet or Wi-Fi
/// hardware by what the system says. Never a public one, and never "all
/// addresses".
pub fn choices(adapters: &[(String, IpAddr, bool)]) -> Vec<Address> {
    let tailscale = |name: &str| {
        name.to_lowercase().starts_with("tailscale")
            // On a Mac it is one of the utun adapters. It has an address in
            // Tailscale's own IPv6 range as well.
            || adapters.iter().any(|(n, a, _)| {
                n == name
                    && matches!(a, IpAddr::V6(a) if a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0])
            })
    };
    let mut out: Vec<Address> = adapters
        .iter()
        .filter_map(|(name, ip, real)| {
            let IpAddr::V4(ip) = *ip else { return None };
            let way = if shared(ip) && tailscale(name) {
                Way::Tailscale
            } else if ip.is_private() && *real {
                Way::Lan
            } else {
                return None;
            };
            let name = name.clone();
            Some(Address { ip, way, name })
        })
        .collect();
    out.sort_by_key(|a| (a.way != Way::Tailscale, a.name.clone(), a.ip));
    out
}

// ---- codes and forms ----

/// No I, L, O or U, which are taken for other signs.
pub const CODE_ABC: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const CODE_LEN: usize = 8;

/// A pairing code as typed: any case, with or without its dash.
pub fn read_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|c| !matches!(c, ' ' | '-'))
        .take(CODE_LEN + 1)
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    let ok = code.len() == CODE_LEN && code.bytes().all(|b| CODE_ABC.contains(&b));
    ok.then_some(code)
}

/// A field of `application/x-www-form-urlencoded` text, the first of its name.
pub fn field(form: &str, name: &str) -> Option<String> {
    form.split('&')
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| decode(v))
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(i + k).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(1), hex(2)) {
            (b'%', Some(x), Some(y)) => {
                out.push((x * 16 + y) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).replace("\r\n", "\n")
}

/// What to call a phone, from what its browser says it is. Only these words
/// ever come out, whatever was sent.
pub fn device_name(user_agent: &str) -> &'static str {
    [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android phone"),
        ("Macintosh", "Mac or iPad"),
        ("Windows", "Windows PC"),
        ("Linux", "Linux computer"),
    ]
    .iter()
    .find(|(has, _)| user_agent.contains(has))
    .map_or("Phone", |(_, name)| name)
}

// ---- colour ----

/// The user's accent, lightened until it can be read on black. Black text on
/// it can be read just as well.
pub fn accent(hex: u32) -> u32 {
    let lin = |c: u32, shift: u32| {
        let v = f64::from((c >> shift) & 0xFF) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let light = |c| 0.2126 * lin(c, 16) + 0.7152 * lin(c, 8) + 0.0722 * lin(c, 0);
    (0..=20)
        .map(|i| {
            [16, 8, 0].iter().fold(0, |out, s| {
                let v = (hex >> s) & 0xFF;
                out | ((v + (255 - v) * i / 20) << s)
            })
        })
        .find(|c| (light(*c) + 0.05) / 0.05 >= 4.5)
        .unwrap_or(0xFF_FFFF)
}

// ---- text ----

/// Without control characters, and without the marks that turn the order of
/// text around.
fn seen(c: char) -> bool {
    matches!(c, '\n' | '\t')
        || !(c.is_control()
            || matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}' | '\u{FEFF}'))
}

/// `text` for the inside of an element or a quoted attribute.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars().filter(|c| seen(*c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The first line, at most `max` characters of it.
pub fn line(text: &str, max: usize) -> String {
    let l = text.trim().lines().next().unwrap_or("").trim();
    let mut out: String = l.chars().take(max).collect();
    if l.chars().count() > max {
        out.push('…');
    }
    out
}

/// The longest text that is read as Markdown. Anything longer is a dump.
pub const MAX_MARKDOWN: usize = 64 * 1024;

/// Markdown as the agents write it, as HTML. What it doesn't know stays text,
/// and so does all of a text over [`MAX_MARKDOWN`].
pub fn markdown(text: &str) -> String {
    if text.len() > MAX_MARKDOWN {
        return format!("<pre>{}</pre>", esc(text));
    }
    formatted(text)
}

/// An agent may be made to write what takes long to read. So every scan from
/// here on goes over a line once, not once for each sign in it.
fn formatted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let t = l.trim_start();
        if t.is_empty() {
            continue;
        }
        if let Some(open) = fence(t) {
            let mut code = String::new();
            for l in lines.by_ref() {
                let end = l.trim();
                if end.starts_with(open) && end.trim_start_matches(&open[..1]).is_empty() {
                    break;
                }
                code.push_str(l);
                code.push('\n');
            }
            out.push_str(&format!("<pre>{}</pre>", esc(&code)));
        } else if let Some(h) = heading(t) {
            out.push_str(&format!("<h3>{}</h3>", inline(h)));
        } else if t.starts_with('|') {
            let mut table = format!("{t}\n");
            while let Some(l) = lines.next_if(|l| l.trim_start().starts_with('|')) {
                table.push_str(l.trim_start());
                table.push('\n');
            }
            out.push_str(&format!("<pre>{}</pre>", esc(&table)));
        } else if let Some((mark, rest)) = bullet(t) {
            let deep = if l.len() - t.len() >= 2 { " deep" } else { "" };
            out.push_str(&format!(
                "<p class=\"li{deep}\"><i>{}</i><span>{}</span></p>",
                esc(mark),
                inline(rest)
            ));
        } else {
            let (class, first) = match t.strip_prefix('>') {
                Some(q) => (" class=\"q\"", q.trim_start()),
                None => ("", t),
            };
            out.push_str(&format!("<p{class}>{}", inline(first)));
            while let Some(l) = lines.next_if(|l| goes_on(l.trim_start())) {
                out.push_str("<br>");
                out.push_str(&inline(l.trim_start()));
            }
            out.push_str("</p>");
        }
    }
    out
}

/// The line belongs to the paragraph before it.
fn goes_on(t: &str) -> bool {
    !(t.is_empty()
        || t.starts_with(['|', '>'])
        || fence(t).is_some()
        || heading(t).is_some()
        || bullet(t).is_some())
}

fn fence(t: &str) -> Option<&str> {
    let sign = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.len() - t.trim_start_matches(sign).len();
    // "```a``` b" is code in a line.
    (n >= 3 && !t[n..].contains('`')).then(|| &t[..n])
}

fn heading(t: &str) -> Option<&str> {
    let rest = t.trim_start_matches('#');
    ((1..=6).contains(&(t.len() - rest.len())) && rest.starts_with(' ')).then(|| rest.trim())
}

fn bullet(t: &str) -> Option<(&str, &str)> {
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            return Some(("•", rest.trim()));
        }
    }
    let n = t.bytes().take_while(u8::is_ascii_digit).count();
    let rest = t[n..].strip_prefix(". ")?;
    (1..=4).contains(&n).then(|| (&t[..n + 1], rest.trim()))
}

/// The runs of backticks in a line: where each starts, and how long the
/// longest one after it is.
struct Ticks {
    runs: Vec<(usize, usize)>,
    at: usize,
}

impl Ticks {
    fn of(t: &str) -> Ticks {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut end = 0;
        for (i, _) in t.match_indices('`') {
            match runs.last_mut() {
                Some(r) if end == i => r.1 += 1,
                _ => runs.push((i, 1)),
            }
            end = i + 1;
        }
        let mut longest = 0;
        for r in runs.iter_mut().rev() {
            let len = std::mem::replace(&mut r.1, longest);
            longest = longest.max(len);
        }
        Ticks { runs, at: 0 }
    }

    /// The longest run after the one at `pos`. `pos` only ever grows.
    fn longest_after(&mut self, pos: usize) -> usize {
        while self.runs.get(self.at + 1).is_some_and(|r| r.0 <= pos) {
            self.at += 1;
        }
        self.runs.get(self.at).map_or(0, |r| r.1)
    }
}

/// Code, bold and links in a line.
fn inline(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    let mut ticks = Ticks::of(t);
    // Whether what ends one of these may still come.
    let (mut bolds, mut links) = (true, true);
    while let Some(i) = rest.find(['`', '*', '[', 'h']) {
        out.push_str(&esc(&rest[..i]));
        rest = &rest[i..];
        let (html, used) = match rest.as_bytes()[0] {
            b'`' => Some(code(rest, ticks.longest_after(t.len() - rest.len()))),
            b'*' => bold(rest, &mut bolds),
            b'[' => link(rest, &mut links),
            _ if out.ends_with(char::is_alphanumeric) => None,
            _ => bare_link(rest),
        }
        .unwrap_or_else(|| (rest[..1].to_string(), 1));
        out.push_str(&html);
        rest = &rest[used..];
    }
    out + &esc(rest)
}

fn code(t: &str, longest_after: usize) -> (String, usize) {
    let n = t.len() - t.trim_start_matches('`').len();
    let end = if n <= longest_after {
        t[n..].find(&t[..n])
    } else {
        None
    };
    match end {
        Some(end) => {
            let html = format!("<code>{}</code>", esc(t[n..n + end].trim()));
            (html, 2 * n + end)
        }
        // The whole run is text.
        None => (t[..n].to_string(), n),
    }
}

fn bold(t: &str, more: &mut bool) -> Option<(String, usize)> {
    let inner = t.strip_prefix("**").filter(|_| *more)?;
    if inner.starts_with([' ', '*']) {
        return None;
    }
    let Some(end) = inner.find("**") else {
        *more = false;
        return None;
    };
    let html = format!("<b>{}</b>", inline(&inner[..end]));
    Some((html, end + 4))
}

/// `https://` only, with the host in plain sight.
fn anchor(text: &str, url: &str) -> Option<String> {
    let host = url
        .strip_prefix("https://")?
        .split(['/', '?', '#', '\\'])
        .next()
        .filter(|h| !h.is_empty() && !h.contains('@'))?;
    if url.chars().any(|c| c.is_whitespace() || !seen(c)) {
        return None;
    }
    let to = if text == url {
        String::new()
    } else {
        format!(" <small>({})</small>", esc(host))
    };
    Some(format!(
        "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>{to}",
        esc(url),
        esc(text)
    ))
}

fn link(t: &str, more: &mut bool) -> Option<(String, usize)> {
    let inner = t.strip_prefix('[').filter(|_| *more)?;
    // Up to the next sign that can't be in it, and no further.
    let Some(end) = inner.find(['[', ']']) else {
        *more = false;
        return None;
    };
    let (text, rest) = (&inner[..end], inner[end..].strip_prefix("](")?);
    let Some(end) = rest.find(')') else {
        *more = false;
        return None;
    };
    let html = anchor(text, &rest[..end]).unwrap_or_else(|| esc(text));
    Some((html, text.len() + end + 4))
}

fn bare_link(t: &str) -> Option<(String, usize)> {
    if !t.starts_with("https://") {
        return None;
    }
    let end = t
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | ')' | ']'))
        .unwrap_or(t.len());
    let url = t[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '*']);
    // One that is no link is text as a whole. There may be more in it.
    Some((anchor(url, url).unwrap_or_else(|| esc(url)), url.len()))
}

// ---- how answers end ----

/// Why an answer ended early, if the stored event `e` says that it did.
pub fn cut_off(e: &Value) -> Option<&'static str> {
    if e["method"] == "turn/completed" {
        return match e["params"]["turn"]["status"].as_str() {
            Some("completed") => None,
            Some("interrupted") => Some("You stopped this answer"),
            _ => Some("Ended early"),
        };
    }
    if e["type"] != "result" || e["is_error"].as_bool() != Some(true) {
        return None;
    }
    let said = e["result"].as_str().unwrap_or("").replace('\u{2019}', "'");
    if said.starts_with("You've hit your ") && said.contains("limit") {
        return Some("Cut off by the usage limit");
    }
    Some(match e["terminal_reason"].as_str() {
        None | Some("aborted_streaming") => "You stopped this answer",
        _ => "Ended early",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ips(list: &[(&str, &str, bool)]) -> Vec<(String, IpAddr, bool)> {
        list.iter()
            .map(|(n, a, real)| (n.to_string(), a.parse().unwrap(), *real))
            .collect()
    }

    #[test]
    fn only_tailscale_and_private_addresses_are_offered() {
        let got = choices(&ips(&[
            ("Ethernet", "192.168.1.20", true),
            ("Wi-Fi", "84.21.3.9", true),
            // Not real hardware, whatever they are called.
            ("windows", "10.77.0.2", false),
            ("Local Area Connection* 3", "192.168.137.1", false),
            ("Ethernet 4", "172.20.0.1", false),
            ("lo", "127.0.0.1", false),
            ("Ethernet 2", "169.254.3.3", true),
            ("Any", "0.0.0.0", true),
            ("Ethernet", "2001:db8::1", true),
            ("Tailscale", "100.101.102.103", false),
        ]));
        let got: Vec<_> = got.iter().map(|a| (a.ip.to_string(), a.way)).collect();
        assert_eq!(
            got,
            [
                ("100.101.102.103".to_string(), Way::Tailscale),
                ("192.168.1.20".to_string(), Way::Lan)
            ]
        );
        // An internet provider's address in Tailscale's range is public.
        assert!(choices(&ips(&[("wwan0", "100.70.1.2", true)])).is_empty());
        // A Mac's adapter has no telling name.
        let mac = choices(&ips(&[
            ("utun4", "100.70.1.2", false),
            ("utun4", "fd7a:115c:a1e0::1", false),
            ("utun3", "10.8.0.2", false),
        ]));
        assert_eq!(mac.len(), 1);
        assert_eq!(mac[0].way, Way::Tailscale);
    }

    #[test]
    fn strangers_are_told_by_their_address() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(Way::Lan.takes(ip("192.168.1.7")));
        assert!(!Way::Lan.takes(ip("8.8.8.8")), "a port opened on a router");
        assert!(!Way::Lan.takes(ip("100.70.1.2")));
        assert!(Way::Tailscale.takes(ip("100.70.1.2")));
        assert!(Way::Tailscale.takes(ip("::ffff:100.70.1.2")));
        assert!(!Way::Tailscale.takes(ip("192.168.1.7")));
        assert!(!Way::Here.takes(ip("192.168.1.7")));
        for w in [Way::Tailscale, Way::Lan, Way::Here] {
            assert_eq!(Way::parse(w.as_str()), Some(w));
            assert!(!w.takes(ip("2001:db8::1")));
        }
    }

    #[test]
    fn codes_and_forms_are_read_leniently_but_only_as_text() {
        assert_eq!(read_code(" ab1o-2lzz ").as_deref(), Some("AB1021ZZ"));
        for bad in ["", "ABCD", "ABCDEFGHJ", "ABCDEFG!", "ÄBCDEFGH"] {
            assert_eq!(read_code(bad), None, "{bad}");
        }
        let f = "a=1&text=x%3Cb%3E+%C3%A9%0D%0Ay&text=second&bad=%zz%4";
        assert_eq!(field(f, "text").as_deref(), Some("x<b> é\ny"));
        assert_eq!(field(f, "bad").as_deref(), Some("%zz%4"));
        assert_eq!(field(f, "ext"), None);
    }

    #[test]
    fn a_phone_cannot_name_itself() {
        let ua = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) <script>";
        assert_eq!(device_name(ua), "iPhone");
        assert_eq!(device_name("<b>evil</b>"), "Phone");
    }

    #[test]
    fn accents_can_be_read_on_black() {
        assert_eq!(accent(0xF5A524), 0xF5A524);
        assert_ne!(accent(0x000000), 0);
        assert_ne!(accent(0x0000FF), 0x0000FF);
    }

    /// The names of the tags in `html`.
    fn tags(html: &str) -> Vec<&str> {
        html.split('<')
            .skip(1)
            .map(|t| t.split(['>', ' ']).next().unwrap())
            .map(|t| t.trim_start_matches('/'))
            .collect()
    }

    #[test]
    fn agent_text_never_becomes_markup() {
        let ours = [
            "p", "pre", "h3", "i", "span", "code", "b", "br", "a", "small",
        ];
        let evil = [
            "<script>alert(1)</script>",
            "<img src=x onerror=alert(1)>",
            "![x](https://evil.example/pixel.png)",
            "[x](javascript:alert(1))",
            "[x](data:text/html,<script>)",
            "[x](https://a.example/\"onclick=\"alert(1))",
            "`<svg>` **<svg>** # <u>",
            "```html\n<style>*{}</style>\n```",
            "| <table> | <td> |\n|--|--|",
            "- <iframe>\n> <form>\n# <input>",
            "https://a.example/<script>",
            "</main></body><form action=https://evil.example>",
        ];
        for e in evil {
            let html = markdown(e);
            for t in tags(&html) {
                assert!(ours.contains(&t), "{t} in {html}");
            }
            assert!(!html.contains("href=\"javascript"), "{html}");
            assert!(!html.contains("\"onclick"), "{html}");
        }
        assert_eq!(esc("a\u{202E}b\u{1b}[1m\0'\""), "ab[1m&#39;&quot;");
        // The text of a link can't hide where it goes.
        let l = markdown("[your bank](https://evil.example/x)");
        assert!(l.contains("(evil.example)"), "{l}");
        for no in [
            "https://bank.example@evil.example/",
            "https://evil.example\\@bank.example",
            "http://a.example/",
            "/chat/1/stop",
        ] {
            let html = markdown(&format!("[x]({no})"));
            assert!(!html.contains("href") || html.contains("(evil.example)"));
        }
    }

    #[test]
    fn markdown_reads_as_meant() {
        let m = markdown(
            "# Done\nFixed **two** `a < b` bugs\nin one go.\n\n- one\n  - deep\n2. two\n\n\
             ```rust\nlet x = 1;\n\n```\nsee https://a.example/x.",
        );
        for has in [
            "<h3>Done</h3>",
            "<p>Fixed <b>two</b> <code>a &lt; b</code> bugs<br>in one go.</p>",
            "<p class=\"li\"><i>•</i><span>one</span></p>",
            "<p class=\"li deep\">",
            "<i>2.</i>",
            "<pre>let x = 1;\n\n</pre>",
            ">https://a.example/x</a>.",
        ] {
            assert!(m.contains(has), "{has} in {m}");
        }
        // Halves of things are text, and end.
        for odd in [
            "``", "**", "** a", "[", "[a](", "```", "`a", "é`é", "h", "* *", "#", "1.",
        ] {
            let _ = markdown(odd);
        }
        assert!(markdown("2 * 3 * 4").contains("2 * 3 * 4"));
        // One that doesn't end takes nothing with it.
        let m = markdown("a ``` b `c` [d [e](https://e.example) **f [g](h");
        for has in ["a ``` b <code>c</code> [d <a ", "**f [g](h"] {
            assert!(m.contains(has), "{m}");
        }
        let m = markdown("https://a@b.example https://c.example");
        assert!(m.contains("https://a@b.example <a "), "{m}");
    }

    #[test]
    fn no_text_takes_long_to_read() {
        const SIZE: usize = 300 * 1024;
        let parts = [
            "`",
            "[",
            "https://@",
            "` ``",
            "**a ",
            "***",
            "[a](",
            "[a](b",
            "[a]",
            "h",
            "https://",
            "https://a.example!",
            "* ",
            "> ",
            "|",
            "# ",
            "```\n",
            "~",
            "`a\n",
            "\n",
            "**`[",
            "**[",
        ];
        let mut texts: Vec<String> = parts.iter().map(|p| p.repeat(SIZE / p.len())).collect();
        // Runs that get shorter and shorter: none ever finds its end.
        texts.push((1..780).rev().map(|n| "`".repeat(n) + " ").collect());
        for t in &texts {
            let what: String = t.chars().take(12).collect();
            // Without the limit as well: it must not be all that helps.
            for read in [markdown, formatted] {
                let began = std::time::Instant::now();
                assert!(!read(t).is_empty() || t.trim().is_empty());
                let took = began.elapsed().as_millis();
                assert!(took < 1500, "{what:?} took {took} ms");
            }
        }
        // Over the limit it is text, with nothing left out.
        let long = "**a** <b>\n".repeat(MAX_MARKDOWN / 5);
        assert_eq!(markdown(&long), format!("<pre>{}</pre>", esc(&long)));
    }

    #[test]
    fn answers_that_ended_early_say_why() {
        let r = |v: Value| cut_off(&v);
        assert_eq!(r(json!({"type": "result", "is_error": false})), None);
        assert_eq!(
            r(json!({"type": "result", "is_error": true})),
            Some("You stopped this answer")
        );
        assert_eq!(
            r(
                json!({"type": "result", "is_error": true, "result": "You\u{2019}ve hit your session limit"})
            ),
            Some("Cut off by the usage limit")
        );
        let codex =
            |s: &str| json!({"method": "turn/completed", "params": {"turn": {"status": s}}});
        assert_eq!(r(codex("completed")), None);
        assert_eq!(r(codex("failed")), Some("Ended early"));
        for quiet in [json!({}), json!([]), json!({"type": "assistant"})] {
            assert_eq!(r(quiet), None);
        }
    }
}
