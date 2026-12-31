//! The active-environment chip and its dropdown: pick "No env", an
//! environment, or open the Environments panel. It sits in the title bar so
//! the URL row keeps its width, and falls back to the URL row when the
//! system title bar hides that row.

use iced::widget::row;
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::domain::environment::AppEnvironment;
use crate::message::{AppMsg, MenuId, Message, SidebarMsg, SidebarPanel};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::{status_dot, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_MD, CONTROL_XL, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_SM, Tokens,
};
use crate::ui::tree_label::{Face, Measured};
use crate::ui::widgets::font::text;

/// Width of the environment dropdown panel.
const MENU_WIDTH: f32 = 280.0;
/// Longest an environment name may grow before it is ellipsized.
const NAME_MAX: f32 = 140.0;

/// The full-height environment chip for the URL row, used when the system
/// title bar hides the title row.
pub fn env_menu<'a>(
    env: Option<&'a AppEnvironment>,
    environments: &'a [AppEnvironment],
    open: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    chip(
        env,
        environments,
        open,
        Metrics {
            height: CONTROL_XL,
            pad_left: SPACE_LG,
            pad_right: SPACE_MD,
            spacing: SPACE_MD,
        },
        t,
    )
}

/// The compact environment chip for the title bar.
pub fn env_menu_compact<'a>(
    env: Option<&'a AppEnvironment>,
    environments: &'a [AppEnvironment],
    open: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    chip(
        env,
        environments,
        open,
        Metrics {
            height: CONTROL_MD,
            pad_left: SPACE_MD,
            pad_right: SPACE_XS,
            spacing: SPACE_XS + 2.0,
        },
        t,
    )
}

struct Metrics {
    height: f32,
    pad_left: f32,
    pad_right: f32,
    spacing: f32,
}

fn chip<'a>(
    env: Option<&'a AppEnvironment>,
    environments: &'a [AppEnvironment],
    open: bool,
    metrics: Metrics,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let (dot, name) = match env {
        Some(e) => (t.status.success, e.name.as_str()),
        None => (t.text_subtle, "No env"),
    };
    let measured = Measured::new(name, TEXT_SM, Face::Regular);
    let fitted = measured.fitted(NAME_MAX);
    let label = fitted.as_deref().unwrap_or(name);
    let trigger = iced::widget::button(
        row![
            status_dot::dot(dot),
            text(label.to_owned()).size(TEXT_SM),
            icons::chevron_down().size(TEXT_SM).color(t.text_muted),
        ]
        .spacing(metrics.spacing)
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .on_press(Message::App(AppMsg::MenuToggled(MenuId::Environment)))
    .height(metrics.height)
    .padding(Padding {
        left: metrics.pad_left,
        right: metrics.pad_right,
        ..Padding::ZERO
    })
    .style(move |_, status| env_chip_style(t, status, open));
    let panel = open.then(|| menu::panel_scrollable(t, env_entries(env, environments), MENU_WIDTH, 360.0));
    let tip = if fitted.is_some() { name.to_owned() } else { "Environment".to_owned() };
    tooltip(
        t,
        menu::popover(trigger, panel, Align::End, Message::App(AppMsg::MenuDismissed)),
        tip,
        None,
    )
}

fn env_chip_style(t: &Tokens, status: iced::widget::button::Status, open: bool) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let lit = open || matches!(status, Status::Hovered | Status::Pressed);
    iced::widget::button::Style {
        background: Some(Background::Color(if lit { t.hover } else { t.surface })),
        text_color: t.text,
        border: Border {
            color: t.border,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    }
}

fn env_entries<'a>(active: Option<&AppEnvironment>, environments: &'a [AppEnvironment]) -> Vec<Entry<'a, Message>> {
    let select = |id: &str| Message::Sidebar(SidebarMsg::EnvironmentSelected(id.to_owned()));
    let mut entries: Vec<Entry<'a, Message>> = vec![
        Item::new("No env", select("")).checked(active.is_none()).into(),
        Entry::Separator,
    ];
    entries.extend(environments.iter().map(|e| {
        Item::new(e.name.as_str(), select(&e.id))
            .checked(active.is_some_and(|a| a.id == e.id))
            .into()
    }));
    if !environments.is_empty() {
        entries.push(Entry::Separator);
    }
    entries.push(
        Item::new("Manage environments…", Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::Environments)))
            .icon(icons::environments())
            .into(),
    );
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(id: &str, name: &str) -> AppEnvironment {
        AppEnvironment {
            id: id.to_owned(),
            name: name.to_owned(),
            variables: Vec::new(),
            is_active: false,
            color: None,
            parent_id: None,
        }
    }

    #[test]
    fn the_environment_menu_puts_no_env_first_then_each_environment_and_manage() {
        let envs = [env("a", "Local"), env("b", "Staging")];
        let entries = env_entries(None, &envs);
        let items: Vec<&menu::Item<'_, Message>> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(item.as_ref()),
                Entry::Heading(_) | Entry::Separator => None,
            })
            .collect();
        let labels: Vec<&str> = items.iter().map(|item| item.test_label()).collect();
        assert_eq!(labels, ["No env", "Local", "Staging", "Manage environments…"]);
        assert!(items[0].test_checked(), "No env is selected when no environment is active");
        assert!(matches!(
            items[0].test_message(),
            Message::Sidebar(SidebarMsg::EnvironmentSelected(id)) if id.is_empty()
        ));
        assert!(!items[1].test_checked() && !items[2].test_checked());
        assert_eq!(entries.len(), 6);
        assert_eq!(env_entries(Some(&envs[0]), &envs).len(), 6);
    }
}
