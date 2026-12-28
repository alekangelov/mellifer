//! Links to `localhost` in what an agent writes. In a chat that works on a
//! box that is the box: the link opens through the port's forward, which is
//! made if there is none. It never falls back to this computer's own port of
//! that number, where something else may answer.

use gpui::Context;
use mellifer_protocol::{BoxForwardParams, Client, ForwardView, method};

use crate::tabs::is_local_url;
use crate::view::MainView;

/// `http://localhost:3000/a`, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    tls: bool,
    port: u16,
    /// With its `/`, or empty.
    path: String,
}

impl Link {
    fn new(url: &str) -> Option<Link> {
        let (scheme, rest) = url.split_once("://")?;
        let tls = match scheme {
            "http" => false,
            "https" => true,
            _ => return None,
        };
        let rest = ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:"]
            .iter()
            .find_map(|h| rest.strip_prefix(h))?;
        if !is_local_url(&format!("http://localhost:{rest}")) {
            return None;
        }
        let (port, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        Some(Link {
            tls,
            port: port.parse().ok()?,
            path: path.into(),
        })
    }

    fn at(&self, port: u16) -> String {
        let s = if self.tls { "s" } else { "" };
        format!("http{s}://localhost:{port}{}", self.path)
    }

    /// The same page through `f`.
    fn through(&self, f: &ForwardView) -> String {
        match &f.url {
            // The names are served without TLS.
            Some(u) if !self.tls => format!("{}{}", u.trim_end_matches('/'), self.path),
            _ => self.at(f.local_port),
        }
    }
}

/// Open `url` if it leads to `localhost`. False: it is something else.
pub fn open(v: &mut MainView, url: &str, cx: &mut Context<MainView>) -> bool {
    let Some(link) = Link::new(url) else {
        // `shop.localhost`: a port of a box by name, served here.
        let named = is_local_url(url);
        if named {
            cx.open_url(url);
        }
        return named;
    };
    let on = v.model.session.as_ref().and_then(|s| s.remote.as_ref());
    let Some(name) = on.map(|r| r.box_name.clone()) else {
        cx.open_url(&link.at(link.port));
        return true;
    };
    let fleet = v.model.fleet.as_deref();
    let known = fleet.and_then(|f| f.find(&name)).and_then(|b| {
        let mut all = b.view.forwards.iter();
        all.find(|f| f.remote_port == link.port)
    });
    if let Some(f) = known {
        cx.open_url(&link.through(f));
        return true;
    }
    if v.model.live.is_none() {
        crate::toast::error(v, format!("Port {} on {name} isn’t open here", link.port));
        cx.notify();
        return true;
    }
    let p = BoxForwardParams {
        name: name.clone(),
        remote_port: link.port,
        local_port: Some(0),
    };
    let asked = cx.background_executor().spawn(async move {
        Client::connect_default()
            .and_then(|mut c| c.call::<_, ForwardView>(method::BOX_FORWARD, p))
            .map_err(|e| e.plain())
    });
    cx.spawn(async move |this, cx| {
        let r = asked.await;
        let _ = this.update(cx, |v, cx| match r {
            Ok(f) => cx.open_url(&link.through(&f)),
            Err(e) => {
                let e = mellifer_core::remote::printable(&e, 300);
                crate::toast::error(v, format!("Port {} on {name}: {e}", link.port));
                cx.notify();
            }
        });
    })
    .detach();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_links_to_this_computer() {
        for (url, at) in [
            ("http://localhost:3000", "http://localhost:3001"),
            (
                "http://127.0.0.1:3000/a?b=1#c",
                "http://localhost:3001/a?b=1#c",
            ),
            ("http://0.0.0.0:3000/", "http://localhost:3001/"),
            ("https://[::1]:3000/x", "https://localhost:3001/x"),
        ] {
            assert_eq!(Link::new(url).unwrap().at(3001), at);
        }
        for url in [
            "http://localhost.evil.dev:3000/",
            "http://localhost:3000@evil.dev/",
            "http://localhost:3000//evil.dev",
            "http://localhost:0/",
            "http://localhost:3000/a b",
            "file://localhost:3000/a",
            "localhost:3000",
            "https://example.com/",
        ] {
            assert_eq!(Link::new(url), None, "{url}");
        }
    }

    /// Clicks through the window until a link opens.
    fn clicked(
        session: crate::model::SessionView,
        cx: &mut gpui::TestAppContext,
    ) -> Option<String> {
        use std::sync::Arc;

        use serde_json::json;
        cx.update(crate::components);
        let forward = json!({"box": "sam", "remote_port": 3000, "local_port": 3002});
        let fleet = crate::model::Fleet {
            projects: vec![
                serde_json::from_value(json!({"id": 1, "name": "web", "path": "/web",
                "sessions": [{"id": 1, "project_id": 1, "kind": "claude", "title": "x",
                    "state": "idle", "created_at": 0, "updated_at": 0}]}))
                .unwrap(),
            ],
            boxes: vec![crate::model::FleetBox {
                view: serde_json::from_value(json!({"name": "sam", "destination": "sam",
                    "added_at": 0, "health": "ok", "forwards": [forward]}))
                .unwrap(),
                hetzner_id: None,
                provision: None,
            }],
            ..Default::default()
        };
        let model = crate::model::Model {
            fleet: Some(Arc::new(fleet)),
            selected: Some("chat:1".into()),
            session: Some(session),
            ..Default::default()
        };
        let (view, cx) = cx.add_window_view(|window, cx| {
            let b = crate::live::Backend::showing(model);
            let mut v = MainView::new(b, window, cx);
            v.page = crate::pages::Page::Session;
            v
        });
        cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(800.)));
        for _ in 0..6 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        for y in (100..700).step_by(8) {
            for x in (300..800).step_by(50) {
                let at = gpui::point(gpui::px(x as f32), gpui::px(y as f32));
                cx.simulate_click(at, Default::default());
                if let Some(u) = cx.opened_url() {
                    return Some(u);
                }
            }
        }
        None
    }

    fn chat() -> crate::model::SessionView {
        let line = "[http://localhost:3000/a](http://localhost:3000/a) ".repeat(8);
        crate::model::SessionView {
            feed: std::sync::Arc::new(vec![crate::model::FeedItem::Prose(line.into())]),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn a_click_opens_this_computers_port(cx: &mut gpui::TestAppContext) {
        let got = clicked(chat(), cx);
        assert_eq!(got.as_deref(), Some("http://localhost:3000/a"));
    }

    #[gpui::test]
    fn a_click_in_a_chat_on_a_box_opens_the_boxs_port(cx: &mut gpui::TestAppContext) {
        let on = crate::model::RemoteShell {
            box_name: "sam".into(),
            destination: "sam".into(),
            dir: None,
        };
        let s = crate::model::SessionView {
            remote: Some(on),
            ..chat()
        };
        let got = clicked(s, cx);
        assert_eq!(got.as_deref(), Some("http://localhost:3002/a"));
    }

    #[test]
    fn a_box_answers_through_its_forward() {
        let mut f = ForwardView {
            remote_port: 3000,
            local_port: 3002,
            ..Default::default()
        };
        let l = Link::new("http://localhost:3000/a").unwrap();
        assert_eq!(l.through(&f), "http://localhost:3002/a");
        f.url = Some("http://shop.localhost:1355/".into());
        assert_eq!(l.through(&f), "http://shop.localhost:1355/a");
        let l = Link::new("https://localhost:3000/a").unwrap();
        assert_eq!(l.through(&f), "https://localhost:3002/a");
    }
}
