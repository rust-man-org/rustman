//! Dialogs that put something somewhere: Save request and New folder, on
//! one location picker of collections, folders and an inline new
//! collection.

use iced::widget::{Space, column, container, row, stack};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::group::Group;
use crate::message::{FolderDialogMsg, Message, SaveDialogMsg, SidebarMsg};
use crate::state::sidebar::{folder_name_input_id, save_name_input_id};
use crate::ui::components::Surface;
use crate::ui::components::{field, scroll};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, CONTROL_XL, HAIRLINE, ICON_LG, ICON_MD, LINE_MD, mono, ROW_HEIGHT, SPACE_LG,
    SPACE_MD, SPACE_XL, SPACE_XS, TAB_INDICATOR, TEXT_CAPTION, TEXT_MD, TEXT_SM, Tokens, line,
};
use crate::ui::widgets::font::{text, text_input};

use super::{Dialog, MEDIUM, cancel, confirm, label, note, panel, title};

/// One level of nesting in the location list.
const INDENT: f32 = ICON_LG + SPACE_XS;
/// Tallest the location list grows before it scrolls, so a long tree never
/// pushes the dialog past the window and its footer buttons out of view.
const LOCATION_LIST_HEIGHT: f32 = 220.0;

/// The location picker's search field, when it has one.
struct Search<'a> {
    text: &'a str,
    changed: fn(String) -> Message,
}

/// What a location picker shows checked and what its rows send.
struct Picker<'a> {
    /// The checked collection or folder; ids are unique across both.
    checked: Option<&'a str>,
    /// The inline "New collection" name while that row is open.
    new_collection: Option<&'a str>,
    /// Filters the collections and folders by name.
    search: Option<Search<'a>>,
    pick: fn(String) -> Message,
    toggle_new: Message,
    name_new: fn(String) -> Message,
    submit: Message,
}

pub(in crate::ui::layout) fn save_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.save_dialog else {
        return Space::new().into();
    };
    let tab = state.tabs.tabs.iter().find(|t| t.id == dialog.tab_id).unwrap_or_else(|| state.tabs.active_tab());
    let method = tab.method.as_str();
    let subtitle = row![
        text(method).size(TEXT_CAPTION).font(mono()).color(t.on_raised.methods.for_method(method)),
        text(tab.url.as_str())
            .size(TEXT_SM)
            .line_height(line(LINE_MD))
            .font(mono())
            .color(t.on_raised.text_muted)
            .wrapping(iced_core::text::Wrapping::None),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    let send = Message::SaveDialog;
    let name = name_field(t, "Request name", &dialog.name)
        .id(save_name_input_id())
        .on_input(move |s| send(SaveDialogMsg::NameChanged(s)))
        .on_submit(send(SaveDialogMsg::Confirm));
    let picker = Picker {
        checked: dialog.new_collection.is_none().then_some(dialog.parent.as_deref()).flatten(),
        new_collection: dialog.new_collection.as_deref(),
        search: Some(Search {
            text: &dialog.search,
            changed: |s| Message::SaveDialog(SaveDialogMsg::SearchChanged(s)),
        }),
        pick: |id| Message::SaveDialog(SaveDialogMsg::ParentSelected(id)),
        toggle_new: send(SaveDialogMsg::ToggleNewCollection),
        name_new: |s| Message::SaveDialog(SaveDialogMsg::NewCollectionNameChanged(s)),
        submit: send(SaveDialogMsg::Confirm),
    };
    let placed = dialog.new_collection.is_some() || dialog.parent.is_some();
    let body = with_hint(
        t,
        column![label(t, "Name"), name, Space::new().height(SPACE_XL), label(t, "Location"), locations(state, t, picker)],
        (!placed).then_some("Choose where to save the request"),
    );
    Dialog {
        width: MEDIUM,
        title: title(t, "Save request"),
        subtitle: Some(container(subtitle).padding(Padding { top: SPACE_XS, ..Padding::ZERO }).into()),
        body: body.into(),
        footer: vec![
            cancel(t, "Cancel", send(SaveDialogMsg::Close)),
            confirm(t, "Save", placed.then(|| send(SaveDialogMsg::Confirm))),
        ],
        dismiss: send(SaveDialogMsg::Close),
    }
    .view(t)
}

/// `body`, then `hint` under it when a location is still missing.
fn with_hint<'a>(t: &'a Tokens, body: iced::widget::Column<'a, Message>, hint: Option<&'static str>) -> iced::widget::Column<'a, Message> {
    match hint {
        Some(hint) => body.push(note(hint, t.on_raised.text_muted)),
        None => body,
    }
}

pub(in crate::ui::layout) fn folder_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.sidebar.folder_dialog else {
        return Space::new().into();
    };
    let send = |msg| Message::Sidebar(SidebarMsg::FolderDialog(msg));
    let name = name_field(t, "New Folder", &dialog.name)
        .id(folder_name_input_id())
        .on_input(move |s| send(FolderDialogMsg::NameChanged(s)))
        .on_submit(send(FolderDialogMsg::Confirmed));
    let tags = name_field(t, "smoke, auth", &dialog.tags)
        .on_input(move |s| send(FolderDialogMsg::TagsChanged(s)))
        .on_submit(send(FolderDialogMsg::Confirmed));
    let picker = Picker {
        checked: dialog.new_collection.is_none().then_some(dialog.parent.as_deref()).flatten(),
        new_collection: dialog.new_collection.as_deref(),
        search: None,
        pick: |id| Message::Sidebar(SidebarMsg::FolderDialog(FolderDialogMsg::ParentSelected(id))),
        toggle_new: send(FolderDialogMsg::NewCollectionToggled),
        name_new: |s| Message::Sidebar(SidebarMsg::FolderDialog(FolderDialogMsg::NewCollectionNameChanged(s))),
        submit: send(FolderDialogMsg::Confirmed),
    };
    let placed = dialog.new_collection.is_some() || dialog.parent.is_some();
    let body = with_hint(
        t,
        column![
            label(t, "Name"),
            name,
            Space::new().height(SPACE_MD),
            label(t, "Tags"),
            tags,
            Space::new().height(SPACE_XL),
            label(t, "Location"),
            locations(state, t, picker)
        ],
        (!placed).then_some("Choose where to put the folder"),
    );
    Dialog {
        width: MEDIUM,
        title: title(t, "New folder"),
        subtitle: None,
        body: body.into(),
        footer: vec![
            cancel(t, "Cancel", send(FolderDialogMsg::Closed)),
            confirm(t, "Create", placed.then(|| send(FolderDialogMsg::Confirmed))),
        ],
        dismiss: send(FolderDialogMsg::Closed),
    }
    .view(t)
}

pub(super) fn name_field<'a>(t: &'a Tokens, placeholder: &'a str, value: &'a str) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .size(TEXT_MD)
        .line_height(line(LINE_MD))
        .padding([(CONTROL_XL - LINE_MD) / 2.0, SPACE_LG])
        .style(move |_, s| field::field_on(t, s, Surface::Raised))
}

/// Collections and their folders as a short tree, then "New collection".
/// A search query keeps matching rows and the parents leading to them.
fn locations<'a>(state: &'a AppState, t: &'a Tokens, picker: Picker<'a>) -> Element<'a, Message> {
    let query = picker.search.as_ref().map_or_else(String::new, |s| s.text.trim().to_lowercase());
    let tree = Tree { state, t, picker: &picker, query };
    let mut list: iced::widget::Column<'a, Message> = column![];
    let mut shown = 0usize;
    for collection in &state.collections {
        let matched = name_matches(&collection.name, &tree.query);
        if !matched && !folders_match(&state.groups, &collection.id, true, &tree.query) {
            continue;
        }
        shown += 1;
        let checked = picker.checked == Some(collection.id.as_str());
        list = list.push(location(t, &collection.name, 0, checked, (picker.pick)(collection.id.clone())));
        list = tree.folders(list, &collection.id, true, 1, matched);
    }
    if !tree.query.is_empty() && shown == 0 {
        let empty: Element<'a, Message> =
            container(text("No collections or folders match").size(TEXT_MD).color(t.on_raised.text_muted))
                .padding([SPACE_MD, SPACE_LG])
                .into();
        list = list.push(empty);
    }
    let new: Element<'a, Message> = if let Some(typed) = picker.new_collection {
        let input = text_input("Collection name", typed)
            .on_input(picker.name_new)
            .on_submit(picker.submit)
            .size(TEXT_MD)
            .padding([SPACE_XS, SPACE_MD])
            .style(move |_, s| field::field_on(t, s, Surface::Raised));
        container(row![icon(icons::folder_plus(), t), input].spacing(SPACE_MD).align_y(Alignment::Center))
            .height(CONTROL_LG)
            .align_y(Alignment::Center)
            .padding([0.0, SPACE_LG])
            .into()
    } else {
        location_button(
            t,
            row![
                icon(icons::folder_plus(), t),
                text("New collection").size(TEXT_MD).color(t.on_raised.text_muted),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
            0,
            false,
            CONTROL_LG,
            picker.toggle_new,
        )
    };
    let mut content = column![];
    if let Some(search) = &picker.search {
        let input = text_input("Search for folder", search.text)
            .on_input(search.changed)
            .size(TEXT_SM)
            .padding([SPACE_XS + 1.0, SPACE_MD])
            .style(move |_, s| field::field_on(t, s, Surface::Raised))
            .icon(iced::widget::text_input::Icon {
                font: icons::ICON_FONT,
                code_point: '\u{e151}',
                size: Some(iced::Pixels(ICON_MD)),
                spacing: SPACE_MD,
                side: iced::widget::text_input::Side::Left,
            });
        content = content.push(container(input).padding([SPACE_XS, HAIRLINE]));
    }
    if !state.collections.is_empty() {
        let divider = container(Space::new().width(Length::Fill).height(HAIRLINE)).style(move |_| container::Style {
            background: Some(Background::Color(t.on_raised.border)),
            ..Default::default()
        });
        let scrolled = container(scroll::vertical(t, list).height(Length::Shrink))
            .width(Length::Fill)
            .max_height(LOCATION_LIST_HEIGHT);
        content = content.push(scrolled).push(Space::new().height(SPACE_XS)).push(divider);
    }
    panel(t, content.push(new)).padding([SPACE_XS + HAIRLINE, HAIRLINE]).into()
}

/// Whether `name` contains `query`, which is already lowercased; an empty
/// query matches everything.
fn name_matches(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query)
}

/// Whether any folder under `parent` matches `query`.
fn folders_match(groups: &[Group], parent: &str, parent_is_collection: bool, query: &str) -> bool {
    groups
        .iter()
        .filter(|g| g.parent_id == parent && g.parent_is_collection == parent_is_collection)
        .any(|g| name_matches(&g.name, query) || folders_match(groups, &g.id, false, query))
}

/// The location tree while it is built: the search query and the picker's
/// message builders.
struct Tree<'a, 'p> {
    state: &'a AppState,
    t: &'a Tokens,
    picker: &'p Picker<'a>,
    query: String,
}

impl<'a> Tree<'a, '_> {
    /// The folders under `parent`, sorted as in the sidebar, each followed
    /// by its own folders. `show_all` keeps every folder under a row that
    /// matched.
    fn folders(
        &self,
        mut list: iced::widget::Column<'a, Message>,
        parent: &str,
        parent_is_collection: bool,
        depth: usize,
        show_all: bool,
    ) -> iced::widget::Column<'a, Message> {
        let (state, t, picker) = (self.state, self.t, self.picker);
        let mut children: Vec<&'a Group> = state
            .groups
            .iter()
            .filter(|g| g.parent_id == parent && g.parent_is_collection == parent_is_collection)
            .collect();
        children.sort_by_key(|g| g.sort_order);
        for group in children {
            let matched = show_all || name_matches(&group.name, &self.query);
            if !matched && !folders_match(&state.groups, &group.id, false, &self.query) {
                continue;
            }
            let checked = picker.checked == Some(group.id.as_str());
            list = list.push(location(t, &group.name, depth, checked, (picker.pick)(group.id.clone())));
            list = self.folders(list, &group.id, false, depth + 1, matched);
        }
        list
    }
}

/// A row's leading icon, centered in the 16 px box the rows align on.
fn icon<'a>(glyph: iced::widget::Text<'a>, t: &'a Tokens) -> Element<'a, Message> {
    container(glyph.size(ICON_MD).color(t.on_raised.text_muted)).center_x(ICON_LG).into()
}

fn location<'a>(t: &'a Tokens, name: &'a str, depth: usize, checked: bool, on_press: Message) -> Element<'a, Message> {
    let mut content = row![
        icon(icons::folder(), t),
        text(name).size(TEXT_MD).color(t.text).width(Length::Fill),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if checked {
        content = content.push(container(icons::check().size(ICON_MD).color(t.accent_text)).center_x(ICON_LG));
    }
    location_button(t, content, depth, checked, ROW_HEIGHT, on_press)
}

fn location_button<'a>(
    t: &'a Tokens,
    content: impl Into<Element<'a, Message>>,
    depth: usize,
    checked: bool,
    height: f32,
    on_press: Message,
) -> Element<'a, Message> {
    let indent = SPACE_LG + depth as f32 * INDENT;
    let padded = container(content).height(Length::Fill).align_y(Alignment::Center).padding(Padding {
        left: indent,
        right: SPACE_LG,
        ..Padding::ZERO
    });
    let inner: Element<'a, Message> = if checked {
        let bar = container(Space::new().width(TAB_INDICATOR).height(Length::Fill)).style(move |_| container::Style {
            background: Some(Background::Color(t.accent)),
            ..Default::default()
        });
        stack![padded, bar].into()
    } else {
        padded.into()
    };
    iced::widget::button(inner)
        .on_press(on_press)
        .width(Length::Fill)
        .height(height)
        .padding(0)
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: if checked {
                    Some(Background::Color(t.on_raised.selected))
                } else {
                    hovered.then_some(Background::Color(t.on_raised.hover))
                },
                text_color: t.text,
                ..Default::default()
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_names_case_insensitively() {
        assert!(name_matches("Users", "users"));
        assert!(name_matches("Users", ""));
        assert!(!name_matches("Users", "orders"));
    }

    #[test]
    fn a_matching_folder_is_found_through_its_parents() {
        let outer = Group::new("api".into(), true, "Admin".into(), 0);
        let inner = Group::new(outer.id.clone(), false, "Users".into(), 0);
        let groups = vec![outer, inner];
        assert!(folders_match(&groups, "api", true, "users"), "nested folder");
        assert!(folders_match(&groups, "api", true, "admin"), "top folder");
        assert!(!folders_match(&groups, "api", true, "billing"));
    }
}
