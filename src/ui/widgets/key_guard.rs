use iced::advanced::widget::{Id, Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::keyboard::key::Physical;
use iced::{Element, Event, Length, Rectangle, Size, Vector, keyboard};

use super::typing_scope::focused_in;

/// Maps a key press to an app-level shortcut message, if it is one.
pub type ShortcutMap<Message> = fn(&keyboard::Key, keyboard::Modifiers) -> Option<Message>;

pub struct KeyGuard<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    enabled: bool,
    on_undo: Option<Message>,
    on_redo: Option<Message>,
    on_idle_undo: Option<Message>,
    untracked: &'a [Id],
    on_send: Message,
    shortcuts: Option<ShortcutMap<Message>>,
}

/// `on_undo` and `on_redo` are `None` while a focused code editor keeps
/// those keys for its own history.
pub fn key_guard<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    on_undo: Option<Message>,
    on_redo: Option<Message>,
    on_send: Message,
) -> KeyGuard<'a, Message, Theme, Renderer> {
    KeyGuard {
        content: content.into(),
        enabled: true,
        on_undo,
        on_redo,
        on_idle_undo: None,
        untracked: &[],
        on_send,
        shortcuts: None,
    }
}

/// Whether a key press is undo (`Some(false)`) or redo (`Some(true)`):
/// Cmd/Ctrl+Z, Cmd/Ctrl+Shift+Z and, off macOS, Ctrl+Y. A key counts by its
/// Latin letter, so the Z key still undoes on a Cyrillic or Greek layout.
pub fn history_key(key: &keyboard::Key, physical: Physical, modifiers: keyboard::Modifiers) -> Option<bool> {
    if !modifiers.command() {
        return None;
    }
    match key.to_latin(physical)?.to_ascii_lowercase() {
        'z' => Some(modifiers.shift()),
        'y' if !cfg!(target_os = "macos") && !modifiers.shift() => Some(true),
        _ => None,
    }
}

impl<'a, Message, Theme, Renderer> KeyGuard<'a, Message, Theme, Renderer> {
    /// What undo does while nothing inside has the focus, in place of
    /// `on_undo`.
    pub fn on_idle_undo(mut self, message: Option<Message>) -> Self {
        self.on_idle_undo = message;
        self
    }

    /// Inputs whose edits no undo step records: while one has the focus,
    /// undo and redo are left to it instead of undoing the request.
    pub fn untracked(mut self, ids: &'a [Id]) -> Self {
        self.untracked = ids;
        self
    }

    /// Off while a modal owns the keyboard: every key then passes through
    /// untouched, so nothing reaches the request behind the modal.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Extra app shortcuts, checked before any child sees the key and
    /// captured when matched — so e.g. Ctrl+L never also lands in an editor.
    /// Pass `None` to disable them (while a modal owns the keyboard).
    pub fn shortcuts(mut self, map: Option<ShortcutMap<Message>>) -> Self {
        self.shortcuts = map;
        self
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for KeyGuard<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
    Message: Clone,
{
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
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
        // A field typed in elsewhere (see `typing_scope`) already took it.
        if self.enabled
            && !shell.is_event_captured()
            && let Event::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, .. }) = event
        {
            use keyboard::key::Named;
            // Always intercept Cmd+Enter so body editors don't also insert a newline.
            if *key == keyboard::Key::Named(Named::Enter) && modifiers.command() {
                shell.publish(self.on_send.clone());
                shell.capture_event();
                return;
            }
            if let Some(map) = self.shortcuts
                && let Some(message) = map(key, *modifiers)
            {
                shell.publish(message);
                shell.capture_event();
                return;
            }
            if let Some(redo) = history_key(key, *physical_key, *modifiers)
                && let Some(message) = if redo { &self.on_redo } else { &self.on_undo }
            {
                let message = match focused_in(&mut self.content, &mut tree.children[0], layout, renderer) {
                    Some(Some(id)) if self.untracked.contains(&id) => None,
                    None if !redo => self.on_idle_undo.as_ref().or(Some(message)),
                    _ => Some(message),
                };
                if let Some(message) = message {
                    shell.publish(message.clone());
                    shell.capture_event();
                    return;
                }
            }
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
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
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<KeyGuard<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Theme: 'a,
    Renderer: 'a + renderer::Renderer,
{
    fn from(guard: KeyGuard<'a, Message, Theme, Renderer>) -> Self {
        Element::new(guard)
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::key::{Code, NativeCode, Physical};
    use iced::keyboard::{Key, Modifiers};

    use super::history_key;

    fn cmd() -> Modifiers {
        if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL }
    }

    fn press(c: &str, code: Code, modifiers: Modifiers) -> Option<bool> {
        history_key(&Key::Character(c.into()), Physical::Code(code), modifiers)
    }

    #[test]
    fn z_undoes_and_shift_z_redoes() {
        assert_eq!(press("z", Code::KeyZ, cmd()), Some(false));
        assert_eq!(press("Z", Code::KeyZ, cmd() | Modifiers::SHIFT), Some(true));
        assert_eq!(press("z", Code::KeyZ, Modifiers::empty()), None, "a typed z");
        let unknown = Physical::Unidentified(NativeCode::Unidentified);
        assert_eq!(history_key(&Key::Character("z".into()), unknown, cmd()), Some(false));
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn ctrl_y_redoes_off_macos() {
        assert_eq!(press("y", Code::KeyY, Modifiers::CTRL), Some(true));
        assert_eq!(press("y", Code::KeyY, Modifiers::CTRL | Modifiers::SHIFT), None);
    }

    #[test]
    fn the_z_key_undoes_on_layouts_without_a_latin_z() {
        assert_eq!(press("я", Code::KeyZ, cmd()), Some(false), "Russian");
        assert_eq!(press("ζ", Code::KeyZ, cmd() | Modifiers::SHIFT), Some(true), "Greek");
        assert_eq!(press("н", Code::KeyY, cmd()).is_some(), !cfg!(target_os = "macos"));
        assert_eq!(press("я", Code::KeyX, cmd()), None);
    }
}
