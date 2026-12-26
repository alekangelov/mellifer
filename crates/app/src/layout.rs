//! Tabs and split panes as plain data: which tabs a project has open, in
//! which pane, and how the panes divide the card. panes.rs draws it.

use serde::{Deserialize, Serialize};

use crate::tabs::BoxTerm;

/// Panes on screen at once. More than this and none is usable.
pub const MAX_PANES: usize = 6;
/// A divider stops here, so no pane can be dragged away.
const MIN_SHARE: f32 = 0.15;

/// One open tab.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tab {
    pub id: u64,
    /// What it shows: a conversation (0) or one of the `TAB_*`.
    pub kind: usize,
    /// The session it is about, as a selection key.
    pub key: Option<String>,
    /// Which of the session's own shells, for a terminal.
    pub shell: u32,
    /// A shell on a whole box instead of the session's.
    pub on_box: Option<BoxTerm>,
    /// Browser: the picked server. Kept while another tab is in front.
    pub served: usize,
    /// History: the picked turn.
    pub turn: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pane {
    pub id: u64,
    pub tabs: Vec<Tab>,
    /// The tab in front. Always in range: a pane without tabs is removed.
    pub on: usize,
}

impl Pane {
    pub fn front(&self) -> &Tab {
        &self.tabs[self.on]
    }

    fn take(&mut self, tab: u64) -> Option<Tab> {
        let ix = self.tabs.iter().position(|t| t.id == tab)?;
        let t = self.tabs.remove(ix);
        // The neighbour comes to the front, as in a browser.
        if ix < self.on || self.on >= self.tabs.len() {
            self.on = self.on.saturating_sub(1);
        }
        Some(t)
    }
}

/// Where a dragged tab would land in a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

impl Zone {
    /// The zone at `x`, `y`, both 0 to 1 across the pane.
    pub fn at(x: f32, y: f32) -> Zone {
        const EDGE: f32 = 0.25;
        let sides = [
            (x, Zone::Left),
            (1. - x, Zone::Right),
            (y, Zone::Top),
            (1. - y, Zone::Bottom),
        ];
        let near = sides
            .into_iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .filter(|(d, _)| *d < EDGE);
        near.map_or(Zone::Center, |(_, z)| z)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(u64),
    Split {
        id: u64,
        /// Side by side, else one above the other.
        row: bool,
        /// The first part's share.
        at: f32,
        parts: Box<[Node; 2]>,
    },
}

impl Node {
    pub fn leaves(&self) -> Vec<u64> {
        match self {
            Node::Leaf(p) => vec![*p],
            Node::Split { parts, .. } => parts.iter().flat_map(Node::leaves).collect(),
        }
    }

    pub fn side_by_side(&self) -> bool {
        match self {
            Node::Leaf(_) => false,
            Node::Split { row, parts, .. } => *row || parts.iter().any(Node::side_by_side),
        }
    }

    /// The pane next to `pane` on that side, the one with the longest common
    /// edge if there are several.
    pub fn beside(&self, pane: u64, side: Zone) -> Option<u64> {
        let mut all = Vec::new();
        self.places([0., 0., 1., 1.], &mut all);
        let (_, [x0, y0, x1, y1]) = *all.iter().find(|(p, _)| *p == pane)?;
        let near = |a: f32, b: f32| (a - b).abs() < 0.001;
        let edge = |[a0, b0, a1, b1]: [f32; 4]| match side {
            Zone::Left if near(a1, x0) => b1.min(y1) - b0.max(y0),
            Zone::Right if near(a0, x1) => b1.min(y1) - b0.max(y0),
            Zone::Top if near(b1, y0) => a1.min(x1) - a0.max(x0),
            Zone::Bottom if near(b0, y1) => a1.min(x1) - a0.max(x0),
            _ => 0.,
        };
        let with = all.iter().map(|(p, at)| (*p, edge(*at)));
        with.filter(|(_, len)| *len > 0.001)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, _)| p)
    }

    /// Every pane's left, top, right and bottom.
    fn places(&self, at: [f32; 4], out: &mut Vec<(u64, [f32; 4])>) {
        match self {
            Node::Leaf(p) => out.push((*p, at)),
            Node::Split {
                row,
                at: share,
                parts,
                ..
            } => {
                let [x0, y0, x1, y1] = at;
                let (mut a, mut b) = (at, at);
                if *row {
                    a[2] = x0 + (x1 - x0) * share;
                    b[0] = a[2];
                } else {
                    a[3] = y0 + (y1 - y0) * share;
                    b[1] = a[3];
                }
                parts[0].places(a, out);
                parts[1].places(b, out);
            }
        }
    }

    fn split(&mut self, pane: u64, new: u64, id: u64, zone: Zone) {
        match self {
            Node::Leaf(p) if *p == pane => {
                let (old, new) = (Node::Leaf(pane), Node::Leaf(new));
                let first = matches!(zone, Zone::Left | Zone::Top);
                *self = Node::Split {
                    id,
                    row: matches!(zone, Zone::Left | Zone::Right),
                    at: 0.5,
                    parts: Box::new(if first { [new, old] } else { [old, new] }),
                };
            }
            Node::Leaf(_) => {}
            Node::Split { parts, .. } => {
                for n in parts.iter_mut() {
                    n.split(pane, new, id, zone);
                }
            }
        }
    }

    /// Without `pane`: its neighbour gets the room. `None` if it was all.
    fn without(self, pane: u64) -> Option<Node> {
        match self {
            Node::Leaf(p) => (p != pane).then_some(Node::Leaf(p)),
            Node::Split { id, row, at, parts } => {
                let [a, b] = *parts;
                match (a.without(pane), b.without(pane)) {
                    (Some(a), Some(b)) => Some(Node::Split {
                        id,
                        row,
                        at,
                        parts: Box::new([a, b]),
                    }),
                    (a, b) => a.or(b),
                }
            }
        }
    }

    fn resize(&mut self, split: u64, share: f32) {
        if let Node::Split { id, at, parts, .. } = self {
            if *id == split {
                *at = share.clamp(MIN_SHARE, 1. - MIN_SHARE);
            }
            for n in parts.iter_mut() {
                n.resize(split, share);
            }
        }
    }
}

/// The open tabs and panes of one project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Space {
    pub root: Node,
    pub panes: Vec<Pane>,
    /// The pane the sidebar, shortcuts and inspector act on.
    pub focus: u64,
}

impl Space {
    pub fn new(pane: u64, tab: Tab) -> Space {
        Space {
            root: Node::Leaf(pane),
            panes: vec![Pane {
                id: pane,
                tabs: vec![tab],
                on: 0,
            }],
            focus: pane,
        }
    }

    pub fn pane(&self, id: u64) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.id == id)
    }

    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.panes.iter().flat_map(|p| &p.tabs)
    }

    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        let mut all = self.panes.iter_mut().flat_map(|p| &mut p.tabs);
        all.find(|t| t.id == id)
    }

    pub fn pane_of(&self, tab: u64) -> Option<u64> {
        let has = |p: &&Pane| p.tabs.iter().any(|t| t.id == tab);
        self.panes.iter().find(has).map(|p| p.id)
    }

    /// An open tab `ok` accepts, `pane`'s own first.
    pub fn find(&self, pane: u64, ok: impl Fn(&Tab) -> bool) -> Option<u64> {
        let own = self.pane(pane).into_iter();
        let all = own.chain(self.panes.iter()).flat_map(|p| &p.tabs);
        all.into_iter().find(|t| ok(t)).map(|t| t.id)
    }

    /// Bring a tab to the front and give its pane the focus.
    pub fn show(&mut self, tab: u64) {
        let Some(id) = self.pane_of(tab) else { return };
        self.focus = id;
        if let Some(p) = self.pane_mut(id) {
            p.on = p.tabs.iter().position(|t| t.id == tab).unwrap_or(p.on);
        }
    }

    /// Open `tab` next to the one in front of `pane`, or in place of it.
    pub fn open(&mut self, pane: u64, tab: Tab, replace: bool) {
        let Some(p) = self.pane_mut(pane) else { return };
        if replace {
            p.tabs[p.on] = tab;
        } else {
            p.on += 1;
            p.tabs.insert(p.on, tab);
        }
    }

    /// Close a tab, and its pane with the last one. `false` if it is the only
    /// tab left, which stays.
    pub fn close(&mut self, tab: u64) -> bool {
        if self.tabs().count() < 2 {
            return false;
        }
        let Some(id) = self.pane_of(tab) else {
            return false;
        };
        if let Some(p) = self.pane_mut(id) {
            p.take(tab);
        }
        self.drop_empty(id);
        true
    }

    fn drop_empty(&mut self, id: u64) {
        if self.pane(id).is_none_or(|p| !p.tabs.is_empty()) {
            return;
        }
        let Some(root) = self.root.clone().without(id) else {
            return;
        };
        self.root = root;
        self.panes.retain(|p| p.id != id);
        if self.focus == id {
            self.focus = self.panes[0].id;
        }
    }

    /// A new pane beside `pane` with `tab` in it. It gets the focus.
    pub fn split(&mut self, pane: u64, new: u64, split: u64, zone: Zone, tab: Tab) -> bool {
        if self.panes.len() >= MAX_PANES || self.pane(pane).is_none() || zone == Zone::Center {
            return false;
        }
        self.root.split(pane, new, split, zone);
        self.panes.push(Pane {
            id: new,
            tabs: vec![tab],
            on: 0,
        });
        self.focus = new;
        true
    }

    /// Move a tab to `pane`, before the tab `before` or at the end.
    pub fn move_to(&mut self, tab: u64, pane: u64, before: Option<u64>) {
        let Some(from) = self.pane_of(tab).filter(|_| before != Some(tab)) else {
            return;
        };
        if self.pane(pane).is_none() {
            return;
        }
        let Some(t) = self.pane_mut(from).and_then(|p| p.take(tab)) else {
            return;
        };
        if let Some(p) = self.pane_mut(pane) {
            let ix = before.and_then(|b| p.tabs.iter().position(|t| t.id == b));
            p.on = ix.unwrap_or(p.tabs.len());
            p.tabs.insert(p.on, t);
        }
        self.focus = pane;
        self.drop_empty(from);
    }

    /// Move a tab into a new pane beside `pane`.
    pub fn move_beside(&mut self, tab: u64, pane: u64, new: u64, split: u64, zone: Zone) -> bool {
        let Some(from) = self.pane_of(tab) else {
            return false;
        };
        let alone = self.pane(from).is_some_and(|p| p.tabs.len() == 1);
        // Splitting a pane off itself changes nothing.
        if alone && from == pane {
            return false;
        }
        let Some(t) = self.tab_mut(tab).cloned() else {
            return false;
        };
        // One goes away when it was that pane's only tab.
        if self.panes.len() - usize::from(alone) >= MAX_PANES {
            return false;
        }
        if let Some(p) = self.pane_mut(from) {
            p.take(tab);
        }
        self.drop_empty(from);
        self.split(pane, new, split, zone, t)
    }

    pub fn resize(&mut self, split: u64, share: f32) {
        self.root.resize(split, share);
    }

    /// Whether it holds together. It is read from a file.
    pub fn is_sound(&self) -> bool {
        let mut drawn = self.root.leaves();
        let mut panes: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        drawn.sort_unstable();
        panes.sort_unstable();
        drawn == panes
            && panes.windows(2).all(|w| w[0] != w[1])
            && panes.len() <= MAX_PANES
            && self.pane(self.focus).is_some()
            && self.panes.iter().all(|p| p.on < p.tabs.len())
    }

    /// The highest id in use.
    pub fn last_id(&self) -> u64 {
        fn splits(n: &Node) -> u64 {
            match n {
                Node::Leaf(p) => *p,
                Node::Split { id, parts, .. } => parts.iter().map(splits).fold(*id, u64::max),
            }
        }
        self.tabs().map(|t| t.id).fold(splits(&self.root), u64::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: u64) -> Tab {
        Tab {
            id,
            key: Some(format!("chat:{id}")),
            ..Tab::default()
        }
    }

    fn ids(s: &Space, pane: u64) -> Vec<u64> {
        s.pane(pane).unwrap().tabs.iter().map(|t| t.id).collect()
    }

    /// Pane 100 with tabs 1, 2, 3 and the last in front.
    fn three() -> Space {
        let mut s = Space::new(100, tab(1));
        s.open(100, tab(2), false);
        s.open(100, tab(3), false);
        s
    }

    #[test]
    fn tabs_open_next_to_the_one_in_front() {
        let mut s = three();
        s.show(1);
        s.open(100, tab(4), false);
        assert_eq!(ids(&s, 100), [1, 4, 2, 3]);
        assert_eq!(s.pane(100).unwrap().front().id, 4);
        s.open(100, tab(5), true);
        assert_eq!(ids(&s, 100), [1, 5, 2, 3]);
    }

    #[test]
    fn the_pane_on_each_side() {
        // 1 | 2 over 3
        let mut n = Node::Leaf(1);
        n.split(1, 2, 10, Zone::Right);
        n.split(2, 3, 11, Zone::Bottom);
        n.resize(11, 0.3);
        assert_eq!(n.beside(1, Zone::Right), Some(3), "the longer one");
        assert_eq!(n.beside(2, Zone::Left), Some(1));
        assert_eq!(n.beside(2, Zone::Bottom), Some(3));
        assert_eq!(n.beside(3, Zone::Top), Some(2));
        assert_eq!(n.beside(1, Zone::Left), None);
        assert_eq!(n.beside(2, Zone::Right), None);
    }

    #[test]
    fn closing_keeps_the_front_tab_in_range() {
        let mut s = three();
        assert!(s.close(1));
        assert_eq!(s.pane(100).unwrap().front().id, 3);
        assert!(s.close(3));
        assert_eq!(s.pane(100).unwrap().front().id, 2);
        assert!(!s.close(2), "the last tab stays");
        assert_eq!(ids(&s, 100), [2]);
    }

    #[test]
    fn splits_nest_and_collapse() {
        let mut s = Space::new(100, tab(1));
        assert!(s.split(100, 101, 9, Zone::Right, tab(2)));
        assert!(s.split(101, 102, 10, Zone::Top, tab(3)));
        assert_eq!(s.root.leaves(), [100, 102, 101]);
        assert!(s.root.side_by_side());
        assert_eq!(s.focus, 102);
        // The last tab of a pane takes the pane with it.
        assert!(s.close(3));
        assert_eq!(s.root.leaves(), [100, 101]);
        assert!(s.pane(s.focus).is_some());
        assert!(s.close(1));
        assert_eq!(s.root, Node::Leaf(101));
    }

    #[test]
    fn dragged_tabs_move_and_split() {
        let mut s = three();
        s.move_to(3, 100, Some(1));
        assert_eq!(ids(&s, 100), [3, 1, 2]);
        assert!(s.move_beside(1, 100, 101, 9, Zone::Left));
        assert_eq!(s.root.leaves(), [101, 100]);
        assert!(!s.move_beside(1, 101, 102, 10, Zone::Left), "already alone");
        // Dropped on the other pane, its old one goes away.
        s.move_to(1, 100, None);
        assert_eq!(s.root, Node::Leaf(100));
        assert_eq!(ids(&s, 100), [3, 2, 1]);
        // A pane that is gone takes nothing.
        s.move_to(1, 101, None);
        assert_eq!(ids(&s, 100), [3, 2, 1]);
    }

    #[test]
    fn there_is_a_limit_on_panes() {
        let mut s = Space::new(100, tab(0));
        for i in 1..MAX_PANES as u64 {
            assert!(s.split(100, 100 + i, i, Zone::Right, tab(i)));
        }
        assert!(!s.split(100, 200, 50, Zone::Right, tab(50)));
        assert_eq!(s.panes.len(), MAX_PANES);
    }

    #[test]
    fn dividers_stop_before_the_edge() {
        let mut s = Space::new(100, tab(1));
        s.split(100, 101, 9, Zone::Bottom, tab(2));
        s.resize(9, 0.01);
        let Node::Split { at, row, .. } = s.root else {
            panic!("not split")
        };
        assert_eq!(at, MIN_SHARE);
        assert!(!row);
    }

    #[test]
    fn a_layout_survives_the_file() {
        let mut s = three();
        s.split(100, 101, 102, Zone::Right, tab(4));
        s.resize(102, 0.3);
        let t = serde_json::to_string(&s).unwrap();
        let back: Space = serde_json::from_str(&t).unwrap();
        assert_eq!(back, s);
        assert!(back.is_sound());
        assert_eq!(back.last_id(), 102);
    }

    #[test]
    fn a_broken_layout_is_noticed() {
        let mut s = three();
        s.panes[0].on = 3;
        assert!(!s.is_sound());
        let mut s = three();
        s.root = Node::Leaf(7);
        assert!(!s.is_sound());
        let mut s = three();
        s.focus = 7;
        assert!(!s.is_sound());
    }

    #[test]
    fn zones_are_the_edges() {
        assert_eq!(Zone::at(0.5, 0.5), Zone::Center);
        assert_eq!(Zone::at(0.1, 0.4), Zone::Left);
        assert_eq!(Zone::at(0.9, 0.5), Zone::Right);
        assert_eq!(Zone::at(0.5, 0.05), Zone::Top);
        assert_eq!(Zone::at(0.5, 0.95), Zone::Bottom);
    }
}
