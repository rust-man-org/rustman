//! Edits to the auth fields.

use crate::message::AuthEdit;
use crate::state::tabs::RequestTabState;

pub(super) fn edit(tab: &mut RequestTabState, edit: AuthEdit) {
    let changed = match edit {
        AuthEdit::Type(id) => id.parse().is_ok_and(|kind| set(&mut tab.auth_type, kind)),
        AuthEdit::BearerToken(v) => set(&mut tab.bearer_token, v),
        AuthEdit::BasicUser(v) => set(&mut tab.basic_user, v),
        AuthEdit::BasicPass(v) => set(&mut tab.basic_pass, v),
        AuthEdit::PassVisibilityToggled => {
            tab.show_basic_pass = !tab.show_basic_pass;
            false
        }
        AuthEdit::ApiKeyName(v) => set(&mut tab.api_key_name, v),
        AuthEdit::ApiKeyValue(v) => set(&mut tab.api_key_value, v),
        AuthEdit::ApiKeyLocation(id) => id.parse().is_ok_and(|place| set(&mut tab.api_key_location, place)),
        AuthEdit::Cookies(v) => set(&mut tab.cookie_string, v),
        AuthEdit::JwtSecret(v) => set(&mut tab.jwt_secret, v),
        AuthEdit::JwtSubject(v) => set(&mut tab.jwt_subject, v),
        AuthEdit::JwtAlgo(v) => set(&mut tab.jwt_algo, v),
    };
    tab.modified |= changed;
}

/// Whether `value` differed from what was there.
fn set<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}
