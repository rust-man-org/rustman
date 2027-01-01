//! The WebSocket panel. The connection itself is a subscription that lives
//! while the tab is connecting or connected.

use iced::Task;

use crate::app::AppState;
use crate::message::{AppMsg, Message, SocketMsg};
use crate::state::tabs::{WsFrame, WsMessage};

pub(super) fn handle(state: &mut AppState, msg: SocketMsg) -> Task<Message> {
    let env = state.environments.iter().find(|e| e.is_active);
    let tab = state.tabs.active_tab_mut();
    match msg {
        SocketMsg::DraftChanged(text) => tab.ws.draft = text,
        SocketMsg::Connect => match rustman_core::template::try_resolve_url(&tab.url, env) {
            Ok(url) => {
                tab.ws.url = url;
                tab.ws.connecting = true;
                tab.ws.connected = false;
                tab.ws.messages.clear();
            }
            Err(error) => state.status_message = Some(error),
        },
        SocketMsg::Disconnect => {
            tab.ws.outgoing_tx = None;
            tab.ws.connected = false;
            tab.ws.connecting = false;
        }
        SocketMsg::Send => {
            if let Some(tx) = tab.ws.outgoing_tx.clone() {
                let text = std::mem::take(&mut tab.ws.draft);
                tab.ws.messages.push(WsMessage::text(&text, WsFrame::Sent));
                return Task::perform(async move { tx.send(text).await }, |_| Message::App(AppMsg::Noop));
            }
        }
    }
    Task::none()
}
