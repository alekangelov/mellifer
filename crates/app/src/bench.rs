//! Only in a build with the `bench` feature: `mellifer-bench` drives the app
//! through its stdin, one command a line, and reads one line of JSON for each
//! from its stdout. Nothing here is in the app people run.

use std::cell::RefCell;
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::profiler::{FrameEvent, FrameTimingCollector, set_trace_enabled};
use gpui::{AppContext, AsyncWindowContext, Context, Keystroke, WeakEntity, Window, point, px};
use serde_json::{Value, json};

use crate::view::MainView;

/// One drawn frame, in milliseconds.
struct Frame {
    /// Building, laying out and painting it.
    draw: f64,
    /// Handing it to the GPU. Can include a wait for the display.
    present: f64,
    drawn: Instant,
    shown: Instant,
}

#[derive(Default)]
struct Frames {
    all: Vec<Frame>,
    half: Option<(Instant, Instant)>,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

impl Frames {
    fn take(&mut self, c: &mut FrameTimingCollector) {
        for e in c.collect_unseen() {
            match e {
                FrameEvent::Draw(d) => self.half = Some((d.draw_start, d.draw_end)),
                FrameEvent::Present(p) => {
                    // Also sent when only the screen is refreshed.
                    if let Some((from, to)) = self.half.take() {
                        self.all.push(Frame {
                            draw: ms(to - from),
                            present: ms(p.present_end.saturating_duration_since(p.present_start)),
                            drawn: from,
                            shown: p.present_end,
                        });
                    }
                }
            }
        }
    }

    fn json(&self, wall: Duration) -> Value {
        let gaps: Vec<f64> = self
            .all
            .windows(2)
            .map(|w| ms(w[1].shown.saturating_duration_since(w[0].shown)))
            .collect();
        json!({
            "seconds": wall.as_secs_f64(),
            "draw": self.all.iter().map(|f| f.draw).collect::<Vec<_>>(),
            "present": self.all.iter().map(|f| f.present).collect::<Vec<_>>(),
            "gap": gaps,
        })
    }
}

struct Driver {
    view: WeakEntity<MainView>,
    seen: FrameTimingCollector,
}

type R = Result<Value, String>;

impl Driver {
    fn with<T>(
        &self,
        cx: &mut AsyncWindowContext,
        f: impl FnOnce(&mut MainView, &mut Window, &mut Context<MainView>) -> T,
    ) -> Result<T, String> {
        self.view.update_in(cx, f).map_err(|e| e.to_string())
    }

    /// Until the frame that shows what was just changed is on its way out.
    async fn shown(&mut self, since: Instant, cx: &mut AsyncWindowContext) -> Result<f64, String> {
        let mut got = Frames::default();
        for _ in 0..5000 {
            got.take(&mut self.seen);
            if let Some(f) = got.all.iter().find(|f| f.drawn >= since) {
                return Ok(ms(f.shown - since));
            }
            nap(cx).await;
        }
        Err("no frame came".into())
    }

    async fn run(&mut self, cmd: &str, arg: &str, cx: &mut AsyncWindowContext) -> R {
        match cmd {
            // Connected, and the sidebar is filled.
            "ready" => {
                for _ in 0..3000 {
                    if self.with(cx, |v, _, _| v.model.live.is_some())? {
                        return Ok(json!(true));
                    }
                    pause(5, cx).await;
                }
                Err("the service never answered".into())
            }
            // Open a session, until its last message is drawn.
            "open" => {
                let (key, items) = arg.split_once(' ').unwrap_or((arg, "1"));
                let want: usize = items.parse().map_err(|_| "how many items?")?;
                self.seen = FrameTimingCollector::new();
                let from = Instant::now();
                let k = key.to_string();
                self.with(cx, |v, _, cx| v.select(k, cx))?;
                loop {
                    let n = self.with(cx, |v, _, _| {
                        let there = !v.opening() && v.model.selected.as_deref() == Some(key);
                        let s = v.model.session.as_ref().filter(|_| there);
                        s.map_or(0, |s| s.feed.len())
                    })?;
                    if n >= want {
                        break;
                    }
                    if from.elapsed() > Duration::from_secs(60) {
                        return Err(format!("{n} of {want} items after a minute"));
                    }
                    nap(cx).await;
                }
                let filled = Instant::now();
                self.with(cx, |_, _, cx| cx.notify())?;
                let drawn = self.shown(filled, cx).await?;
                Ok(json!(ms(filled - from) + drawn))
            }
            // Record frames for so many seconds.
            "frames" | "scroll" => {
                let secs: f64 = arg.parse().map_err(|_| "how long?")?;
                let wall = Duration::from_secs_f64(secs);
                let from = Instant::now();
                self.seen = FrameTimingCollector::new();
                let mut got = Frames::default();
                let on = Rc::new(RefCell::new(true));
                if cmd == "scroll" {
                    let (view, on) = (self.view.clone(), on.clone());
                    self.with(cx, |_, window, _| scroll_on(view, on, from, wall, window))?;
                }
                while from.elapsed() < wall {
                    pause(100, cx).await;
                    got.take(&mut self.seen);
                }
                *on.borrow_mut() = false;
                Ok(got.json(from.elapsed()))
            }
            // Press a key in the message box so many times.
            "type" => {
                let n: usize = arg.parse().map_err(|_| "how often?")?;
                self.with(cx, |v, w, cx| v.focus_input(w, cx))?;
                pause(500, cx).await;
                let key = Keystroke::parse("a").map_err(|e| e.to_string())?;
                let mut all = Vec::new();
                for i in 0..n {
                    // Not in step with the display.
                    pause(60 + (i as u64 * 7) % 17, cx).await;
                    self.seen = FrameTimingCollector::new();
                    let from = Instant::now();
                    let k = key.clone();
                    // Outside of the view's own update, as a real key comes.
                    cx.update(|w, cx| w.dispatch_keystroke(k, cx))
                        .map_err(|e| e.to_string())?;
                    all.push(self.shown(from, cx).await?);
                }
                let there = self.with(cx, |v, _, cx| v.input.read(cx).value().len())?;
                if there < n {
                    return Err(format!("{there} of {n} letters arrived"));
                }
                Ok(json!(all))
            }
            // One more pane; `open` fills it.
            // `pane 2 bottom 0.5`: divide the second pane opened, which keeps half.
            "pane" => {
                let mut a = arg.split(' ');
                let n: usize = a.next().and_then(|n| n.parse().ok()).ok_or("which one?")?;
                let zone = match a.next() {
                    Some("bottom") => crate::layout::Zone::Bottom,
                    _ => crate::layout::Zone::Right,
                };
                let share: f32 = a.next().and_then(|n| n.parse().ok()).unwrap_or(0.5);
                self.with(cx, |v, w, cx| {
                    let mut all = v.panes_on_screen();
                    all.sort_unstable();
                    if let Some(id) = all.get(n - 1) {
                        v.focus_pane(*id);
                    }
                    v.split_pane(zone, cx);
                    v.share_last(share);
                    v.settle_panes(w, cx);
                })?;
                Ok(json!(true))
            }
            "page" => {
                let p = crate::pages::Page::from_name(arg).ok_or("no such page")?;
                self.with(cx, |v, _, cx| v.go(p, cx))?;
                Ok(json!(true))
            }
            // What `git diff` printed into this file, in the demo's changes.
            "diff" => {
                let text = std::fs::read_to_string(arg).map_err(|e| e.to_string())?;
                self.with(cx, |v, _, cx| crate::pages::changes::load(v, &text, cx))?;
                Ok(json!(true))
            }
            "terminal" => {
                self.with(cx, |v, _, cx| v.set_tab(crate::tabs::TAB_TERMINAL, cx))?;
                Ok(json!(true))
            }
            "term-send" => {
                let line = format!("{arg}\r");
                self.with(cx, |v, _, _| {
                    let p = crate::tabs::front_term(v).ok_or("no terminal")?;
                    p.write(line.as_bytes());
                    Ok(json!(true))
                })?
            }
            // When the terminal shows this, in nanoseconds since 1970, and the
            // frames until then.
            "term-wait" => {
                let from = Instant::now();
                self.seen = FrameTimingCollector::new();
                let mut got = Frames::default();
                loop {
                    let there = self.with(cx, |v, _, _| {
                        crate::tabs::front_term(v)
                            .is_some_and(|p| p.lines().iter().any(|l| l.contains(arg)))
                    })?;
                    if there {
                        let now = SystemTime::now().duration_since(UNIX_EPOCH);
                        got.take(&mut self.seen);
                        let mut v = got.json(from.elapsed());
                        v["at"] = json!(now.unwrap_or_default().as_nanos() as f64);
                        return Ok(v);
                    }
                    if from.elapsed() > Duration::from_secs(180) {
                        return Err(format!("{arg} never came"));
                    }
                    got.take(&mut self.seen);
                    pause(5, cx).await;
                }
            }
            // Keys as from the keyboard: `ctrl-shift-t g c`. No real ones, so
            // nothing else on the computer gets them.
            "press" => {
                for k in arg.split(' ') {
                    let k = Keystroke::parse(k.to_string().leak()).map_err(|e| e.to_string())?;
                    cx.update(|w, cx| w.dispatch_keystroke(k, cx))
                        .map_err(|e| e.to_string())?;
                    pause(60, cx).await;
                }
                Ok(json!(true))
            }
            // Move the mouse to `x y` with Ctrl (⌘) down, and click with `!`.
            "ctrl-mouse" => {
                let at: Vec<f32> = arg.split(' ').filter_map(|n| n.parse().ok()).collect();
                let [x, y] = at[..] else {
                    return Err("where?".into());
                };
                let position = point(px(x), px(y));
                let modifiers = cx
                    .update(|_, cx| gpui::Modifiers::secondary_key(cx))
                    .map_err(|e| e.to_string())?;
                let mut all = vec![gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position,
                    modifiers,
                    ..Default::default()
                })];
                if arg.ends_with('!') {
                    all.push(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        position,
                        modifiers,
                        click_count: 1,
                        ..Default::default()
                    }));
                }
                for ev in all {
                    cx.update(|w, cx| w.dispatch_event(ev, cx))
                        .map_err(|e| e.to_string())?;
                    pause(60, cx).await;
                }
                Ok(json!(true))
            }
            // Paste this into the terminal, not the user's clipboard.
            "paste" => {
                let text = arg.replace("\\n", "\n");
                self.with(cx, |v, _, cx| {
                    if let Some(key) = crate::tabs::front_key(v) {
                        crate::term_find::paste_text(v, &key, &text, cx);
                    }
                })?;
                Ok(json!(true))
            }
            "hide" => {
                cx.update(crate::shell::put_away)
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            "quit" => {
                cx.update(|_, cx| cx.quit()).map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            _ => Err(format!("unknown command {cmd}")),
        }
    }
}

async fn pause(ms: u64, cx: &AsyncWindowContext) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

/// About a millisecond. `pause(1)` takes up to 16 on Windows, so everything
/// that was looked for with it seemed to take a multiple of that.
async fn nap(cx: &AsyncWindowContext) {
    cx.background_spawn(async { std::thread::sleep(Duration::from_millis(1)) })
        .await;
}

/// Up through the feed and down again, a step for every frame.
fn scroll_on(
    view: WeakEntity<MainView>,
    on: Rc<RefCell<bool>>,
    from: Instant,
    wall: Duration,
    window: &mut Window,
) {
    window.on_next_frame(move |window, cx| {
        if !*on.borrow() {
            return;
        }
        let k = from.elapsed().as_secs_f32() / wall.as_secs_f32();
        let _ = view.update(cx, |v, cx| {
            let end = f32::from(v.feed_scroll.max_offset().y);
            let up = if k < 0.5 { 1. - 2. * k } else { 2. * k - 1. };
            // The changes, when they are in front: down from the top, and back.
            if let Some(l) = crate::pages::changes::list_of(v) {
                let end = l.max_offset_for_scrollbar().y;
                l.set_offset_from_scrollbar(point(px(0.), -end * (1. - up)));
                return cx.notify();
            }
            v.feed_scroll.glide_to(point(px(0.), px(-end * up)));
            cx.notify();
        });
        scroll_on(view, on, from, wall, window);
    });
}

pub fn start(window: &mut Window, cx: &mut Context<MainView>) {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    set_trace_enabled(true);
    let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
    cx.spawn_in(window, async move |view, cx| {
        let mut d = Driver {
            view,
            seen: FrameTimingCollector::new(),
        };
        loop {
            // Waits on another thread, so the app is as idle as without it.
            let rx = rx.clone();
            let line = cx.background_spawn(async move { rx.lock().ok()?.recv().ok() });
            let Some(line) = line.await else { break };
            let (cmd, arg) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            let said = match d.run(cmd, arg, cx).await {
                Ok(v) => json!({"ok": v}),
                Err(e) => json!({"error": e}),
            };
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{said}").and_then(|()| out.flush());
        }
    })
    .detach();
}
