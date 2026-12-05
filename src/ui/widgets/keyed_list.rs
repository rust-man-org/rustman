//! A column whose children keep their widget state by key, not position.
//!
//! iced's keyed column only follows one insertion or removal point per
//! rebuild, so a list that drops its oldest row while gaining a new one
//! (a capped feed) hands every row the state of its neighbour — and text
//! state is its shaped paragraph, so every row is shaped again.

use std::collections::HashMap;

use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::widget::Column;
use iced::{Element, Event, Length, Pixels, Rectangle, Size, Vector};

pub struct KeyedList<'a, Message, Theme, Renderer> {
    keys: Vec<u64>,
    column: Column<'a, Message, Theme, Renderer>,
}

struct Keys(Vec<u64>);

pub fn keyed_list<'a, Message, Theme, Renderer: renderer::Renderer>(
    children: impl IntoIterator<Item = (u64, Element<'a, Message, Theme, Renderer>)>,
) -> KeyedList<'a, Message, Theme, Renderer> {
    let (keys, children): (Vec<u64>, Vec<_>) = children.into_iter().unzip();
    KeyedList {
        keys,
        column: Column::with_children(children),
    }
}

impl<Message, Theme, Renderer: renderer::Renderer> KeyedList<'_, Message, Theme, Renderer> {
    pub fn spacing(mut self, amount: impl Into<Pixels>) -> Self {
        self.column = self.column.spacing(amount);
        self
    }
}

impl<Message, Theme, Renderer: renderer::Renderer> Widget<Message, Theme, Renderer>
    for KeyedList<'_, Message, Theme, Renderer>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Keys>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Keys(self.keys.clone()))
    }

    fn children(&self) -> Vec<Tree> {
        self.column.children()
    }

    fn diff(&self, tree: &mut Tree) {
        let Tree { state, children, .. } = tree;
        let Keys(keys) = state.downcast_mut::<Keys>();
        if *keys != self.keys {
            let mut by_key: HashMap<u64, Tree> = keys.drain(..).zip(children.drain(..)).collect();
            children.extend(self.keys.iter().map(|key| by_key.remove(key).unwrap_or_else(Tree::empty)));
            keys.clone_from(&self.keys);
        }
        self.column.diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.column.size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.column.layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.column.operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.column.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.column.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.column.draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.column.overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: renderer::Renderer + 'a> From<KeyedList<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
{
    fn from(list: KeyedList<'a, Message, Theme, Renderer>) -> Self {
        Element::new(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A widget whose state is the key it was created for.
    struct Probe(u64);

    impl Widget<(), iced::Theme, ()> for Probe {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<u64>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(self.0)
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Shrink, Length::Shrink)
        }

        fn layout(&mut self, _tree: &mut Tree, _renderer: &(), _limits: &layout::Limits) -> layout::Node {
            layout::Node::new(Size::ZERO)
        }

        fn draw(
            &self,
            _tree: &Tree,
            _renderer: &mut (),
            _theme: &iced::Theme,
            _style: &renderer::Style,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
        }
    }

    fn list(keys: std::ops::Range<u64>) -> Element<'static, (), iced::Theme, ()> {
        keyed_list(keys.map(|k| (k, Element::new(Probe(k))))).into()
    }

    fn states(tree: &Tree) -> Vec<u64> {
        tree.children.iter().map(|child| *child.state.downcast_ref::<u64>()).collect()
    }

    /// The oldest row leaves as a new one arrives: each remaining row keeps
    /// its own state, and only the new one starts fresh.
    #[test]
    fn rows_keep_their_state_as_the_list_slides() {
        let mut tree = Tree::new(list(0..200));
        tree.diff(list(1..201));
        assert_eq!(states(&tree), (1..201).collect::<Vec<_>>());
        tree.diff(list(5..203));
        assert_eq!(states(&tree), (5..203).collect::<Vec<_>>());
    }
}
