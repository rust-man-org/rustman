//! The script console: what the scripts printed, selectable, each line
//! under a dim tag naming the script that printed it.

use std::ops::Range;

use iced::advanced::text::highlighter::{Format, Highlighter};
use iced::widget::{Space, column, container, row, text, text_editor};
use iced::{Alignment, Background, Border, Color, Element, Length};

use crate::message::{Message, ResponseMsg};
use crate::state::console::tag_len;
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{Size, Variant, button};
use crate::ui::theme::{MONO, Palette, Tokens, UI_FONT_MEDIUM};

const LINE_HEIGHT: f32 = 20.0;
const MIN_HEIGHT: f32 = 140.0;

/// Widget id of the console's lines.
pub const CONSOLE_ID: &str = "script-console";

/// The console's header and its lines, at most `max_height` tall.
pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens, max_height: f32) -> Element<'a, Message> {
    let header = row![
        text(crate::i18n::tr("Console")).size(11).color(t.text_muted).font(UI_FONT_MEDIUM),
        Space::new().width(Length::Fill),
        button(t, crate::i18n::tr("Copy"), Variant::Ghost, Size::Compact).on_press(Message::Response(ResponseMsg::CopyConsole)),
        button(t, crate::i18n::tr("Clear"), Variant::Ghost, Size::Compact).on_press(Message::Response(ResponseMsg::ClearConsole)),
    ]
    .align_y(Alignment::Center);
    let lines = tab.console_editor.line_count().max(1);
    let height = (lines as f32 * LINE_HEIGHT + 24.0).clamp(MIN_HEIGHT.min(max_height), max_height);
    let editor = text_editor(&tab.console_editor)
        .id(CONSOLE_ID)
        .on_action(|a| Message::Response(ResponseMsg::ConsoleEdited(a)))
        .font(MONO)
        .size(12)
        .height(height)
        .style(|_theme, _status| text_editor::Style {
            background: Background::Color(Palette::surface()),
            border: Border::default(),
            placeholder: Palette::text_subtle(),
            value: Palette::text(),
            selection: Palette::accent_soft(),
        })
        .highlight_with::<Tags>(t.text_subtle, |dim, _theme| Format { color: Some(*dim), font: None });
    column![
        container(header).padding([4, 12]),
        container(editor).padding([2, 10]).width(Length::Fill),
    ]
    .into()
}

/// Dims the tag a line starts with.
struct Tags {
    dim: Color,
    line: usize,
}

impl Highlighter for Tags {
    type Settings = Color;
    type Highlight = Color;
    type Iterator<'a> = std::option::IntoIter<(Range<usize>, Color)>;

    fn new(dim: &Color) -> Self {
        Self { dim: *dim, line: 0 }
    }

    fn update(&mut self, dim: &Color) {
        self.dim = *dim;
        self.line = 0;
    }

    fn change_line(&mut self, line: usize) {
        self.line = self.line.min(line);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        self.line += 1;
        tag_len(line).map(|len| (0..len, self.dim)).into_iter()
    }

    fn current_line(&self) -> usize {
        self.line
    }
}
