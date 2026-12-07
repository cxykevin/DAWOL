// SPDX-License-Identifier: AGPL-3.0-or-later

//! Retained node tree, focus ring and hit testing.
//!
//! Only the minimal M0 surface is implemented: nodes own an id, a parent, an
//! ordered child list and a logical bounds rectangle. Painting is immediate and
//! lives in [`crate::paint::PaintList`].

use crate::input::InputEvent;
use crate::paint::{Point, Rect};

pub type NodeId = u32;

/// A single retained UI node.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub bounds: Rect,
    pub visible: bool,
    pub focusable: bool,
}

impl Node {
    /// Whether the node can receive a pointer hit with the given position.
    #[must_use]
    pub fn hit(&self, p: Point) -> bool {
        self.visible && self.bounds.contains(p)
    }
}

/// Keyboard focus traversal order.
///
/// Nodes are registered in tree order; `next`/`prev` wrap around and skip
/// nothing (visibility is a rendering concern, focus order is explicit).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FocusRing {
    order: Vec<NodeId>,
    focused: Option<NodeId>,
}

impl FocusRing {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a node to the traversal order (idempotent).
    pub fn register(&mut self, id: NodeId) {
        if !self.order.contains(&id) {
            self.order.push(id);
        }
    }

    pub fn unregister(&mut self, id: NodeId) {
        self.order.retain(|&n| n != id);
        if self.focused == Some(id) {
            self.focused = None;
        }
    }

    #[must_use]
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    #[must_use]
    pub fn order(&self) -> &[NodeId] {
        &self.order
    }

    /// Focuses `id` when it is registered; returns whether it took effect.
    pub fn focus(&mut self, id: Option<NodeId>) -> bool {
        match id {
            Some(id) if self.order.contains(&id) => {
                self.focused = Some(id);
                true
            }
            Some(_) => false,
            None => {
                self.focused = None;
                true
            }
        }
    }

    /// Moves focus to the next registered node, wrapping around.
    pub fn focus_next(&mut self) -> Option<NodeId> {
        self.step(1)
    }

    /// Moves focus to the previous registered node, wrapping around.
    pub fn focus_prev(&mut self) -> Option<NodeId> {
        self.step(-1)
    }

    fn step(&mut self, dir: isize) -> Option<NodeId> {
        if self.order.is_empty() {
            self.focused = None;
            return None;
        }
        let current = self
            .focused
            .and_then(|id| self.order.iter().position(|&n| n == id));
        let len = self.order.len() as isize;
        let next = match current {
            Some(i) => (i as isize + dir).rem_euclid(len) as usize,
            None => {
                if dir > 0 {
                    0
                } else {
                    self.order.len() - 1
                }
            }
        };
        self.focused = Some(self.order[next]);
        self.focused
    }
}

/// Minimal retained UI: a flat node arena plus focus and pointer state.
///
/// Nodes are stored in creation order; hit testing walks that order backwards
/// so the most recently created (topmost) node wins.
#[derive(Debug, Clone, Default)]
pub struct Ui {
    nodes: Vec<Node>,
    focus: FocusRing,
    pointer: Option<Point>,
    hovered: Option<NodeId>,
    pressed: Option<NodeId>,
}

impl Ui {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a root node and returns its id.
    pub fn add_node(&mut self, bounds: Rect) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            id,
            parent: None,
            children: Vec::new(),
            bounds,
            visible: true,
            focusable: true,
        });
        self.focus.register(id);
        id
    }

    /// Adds a child node under `parent`.
    ///
    /// Returns `None` when the parent does not exist; the child is only
    /// registered for focus when it is focusable.
    pub fn add_child(&mut self, parent: NodeId, bounds: Rect) -> Option<NodeId> {
        self.node(parent)?;
        let id = self.add_node(bounds);
        let child = self.node_mut(id)?;
        child.parent = Some(parent);
        if let Some(p) = self.node_mut(parent) {
            p.children.push(id);
        }
        Some(id)
    }

    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id as usize)
    }

    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn set_bounds(&mut self, id: NodeId, bounds: Rect) -> bool {
        match self.node_mut(id) {
            Some(node) => {
                node.bounds = bounds;
                true
            }
            None => false,
        }
    }

    pub fn set_visible(&mut self, id: NodeId, visible: bool) -> bool {
        match self.node_mut(id) {
            Some(node) => {
                node.visible = visible;
                true
            }
            None => false,
        }
    }

    pub fn set_focusable(&mut self, id: NodeId, focusable: bool) {
        if let Some(node) = self.node_mut(id) {
            node.focusable = focusable;
            if focusable {
                self.focus.register(id);
            } else {
                self.focus.unregister(id);
            }
        }
    }

    #[must_use]
    pub fn focus_ring(&self) -> &FocusRing {
        &self.focus
    }

    #[must_use]
    pub fn focused(&self) -> Option<NodeId> {
        self.focus.focused()
    }

    pub fn focus_next(&mut self) -> Option<NodeId> {
        self.focus.focus_next()
    }

    pub fn focus_prev(&mut self) -> Option<NodeId> {
        self.focus.focus_prev()
    }

    #[must_use]
    pub fn hovered(&self) -> Option<NodeId> {
        self.hovered
    }

    #[must_use]
    pub fn pressed(&self) -> Option<NodeId> {
        self.pressed
    }

    #[must_use]
    pub fn pointer_pos(&self) -> Option<Point> {
        self.pointer
    }

    /// Topmost visible node containing `p`.
    ///
    /// Later nodes paint on top of earlier ones, so the scan is reversed.
    #[must_use]
    pub fn hit_test(&self, p: Point) -> Option<NodeId> {
        self.nodes
            .iter()
            .rev()
            .find(|node| node.hit(p))
            .map(|node| node.id)
    }

    /// Routes one event through the small M0 state machine.
    ///
    /// Returns the node the event hit, if any. Pointer-down focuses the hit
    /// node when focusable and otherwise clears focus.
    pub fn handle_event(&mut self, ev: &InputEvent) -> Option<NodeId> {
        let hit = ev.pos().and_then(|p| self.hit_test(p));
        match ev {
            InputEvent::PointerDown { pos, .. } => {
                self.pointer = Some(*pos);
                self.hovered = hit;
                self.pressed = hit;
                let focusable = hit.is_some_and(|id| self.node(id).is_some_and(|n| n.focusable));
                self.focus.focus(if focusable { hit } else { None });
            }
            InputEvent::PointerMove { pos, .. } => {
                self.pointer = Some(*pos);
                self.hovered = hit;
            }
            InputEvent::PointerUp { pos, .. } => {
                self.pointer = Some(*pos);
                self.hovered = hit;
                self.pressed = None;
            }
            InputEvent::Wheel { pos, .. } => {
                self.pointer = Some(*pos);
            }
            InputEvent::KeyDown { key, .. } if key == "Tab" => {
                self.focus.focus_next();
            }
            InputEvent::KeyDown { .. } => {}
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputEvent, PointerButton};

    #[test]
    fn hit_test_prefers_topmost_and_skips_hidden() {
        let mut ui = Ui::new();
        let back = ui.add_node(Rect::new(0.0, 0.0, 100.0, 100.0));
        let front = ui.add_node(Rect::new(20.0, 20.0, 40.0, 40.0));

        assert_eq!(ui.hit_test(Point::new(30.0, 30.0)), Some(front));
        assert_eq!(ui.hit_test(Point::new(5.0, 5.0)), Some(back));
        assert_eq!(ui.hit_test(Point::new(500.0, 500.0)), None);

        ui.set_visible(front, false);
        assert_eq!(ui.hit_test(Point::new(30.0, 30.0)), Some(back));
    }

    #[test]
    fn pointer_down_updates_focus_and_pressed() {
        let mut ui = Ui::new();
        let a = ui.add_node(Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = ui.add_node(Rect::new(20.0, 0.0, 10.0, 10.0));

        let ev = InputEvent::PointerDown {
            id: 1,
            pos: Point::new(21.0, 1.0),
            button: PointerButton::Left,
        };
        assert_eq!(ui.handle_event(&ev), Some(b));
        assert_eq!(ui.focused(), Some(b));
        assert_eq!(ui.pressed(), Some(b));

        let up = InputEvent::PointerUp {
            id: 1,
            pos: Point::new(21.0, 1.0),
            button: PointerButton::Left,
        };
        ui.handle_event(&up);
        assert_eq!(ui.pressed(), None);

        let miss = InputEvent::PointerDown {
            id: 2,
            pos: Point::new(200.0, 200.0),
            button: PointerButton::Left,
        };
        assert_eq!(ui.handle_event(&miss), None);
        assert_eq!(ui.focused(), None);
        assert_eq!(ui.focus_ring().order(), &[a, b][..]);
    }

    #[test]
    fn focus_ring_wraps_in_both_directions() {
        let mut ring = FocusRing::new();
        ring.register(3);
        ring.register(7);
        ring.register(9);

        assert_eq!(ring.focused(), None);
        assert_eq!(ring.focus_next(), Some(3));
        assert_eq!(ring.focus_next(), Some(7));
        assert_eq!(ring.focus_prev(), Some(3));
        assert_eq!(ring.focus_prev(), Some(9));
        assert!(!ring.focus(Some(42)));
        assert_eq!(ring.focused(), Some(9));
        assert!(ring.focus(None));
        assert_eq!(ring.focused(), None);
        ring.unregister(9);
        assert_eq!(ring.order(), &[3, 7]);
    }

    #[test]
    fn child_nodes_are_linked() {
        let mut ui = Ui::new();
        let root = ui.add_node(Rect::new(0.0, 0.0, 200.0, 200.0));
        let child = ui
            .add_child(root, Rect::new(10.0, 10.0, 20.0, 20.0))
            .unwrap();
        assert_eq!(ui.node(child).unwrap().parent, Some(root));
        assert_eq!(ui.node(root).unwrap().children, vec![child]);
        assert!(ui.add_child(99, Rect::ZERO).is_none());
    }
}
