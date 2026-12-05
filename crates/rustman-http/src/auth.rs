use reqwest::header::{HeaderName, HeaderValue};
use rustman_core::domain::model::Auth;

use crate::error::SendError;

/// The header `auth` adds, as [`Auth::header`] spells it.
pub(crate) fn auth_header(
    auth: &Auth<String>,
) -> Result<Option<(HeaderName, HeaderValue)>, SendError> {
    let Some((name, value)) = auth.header() else {
        return Ok(None);
    };
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| SendError::ApiKeyHeader(name.to_owned()))?;
    match HeaderValue::try_from(value) {
        Ok(value) => Ok(Some((name, value))),
        Err(_) => Err(SendError::HeaderValue(name.as_str().to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::collection::SavedRequest;
    use rustman_core::domain::environment::AppEnvironment;
    use rustman_core::domain::request::AuthType;

    use super::*;

    fn env_with(vars: &[(&str, &str)]) -> AppEnvironment {
        AppEnvironment {
            id: "test".to_owned(),
            name: "test".to_owned(),
            variables: vars
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            is_active: true,
        }
    }

    #[test]
    fn auth_fields_take_environment_variables() {
        let env = env_with(&[
            ("token", "abc"),
            ("user", "bob"),
            ("pass", "pw"),
            ("sid", "s1"),
        ]);
        let mut req = SavedRequest::new_in("c".to_owned(), "r".to_owned());
        let header = |req: &SavedRequest| {
            auth_header(&req.resolve(Some(&env)).auth)
                .unwrap()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
        };

        req.auth_type = AuthType::Bearer;
        req.bearer_token = "{{token}}".to_owned();
        assert_eq!(
            header(&req),
            Some(("authorization".to_owned(), "Bearer abc".to_owned()))
        );

        req.auth_type = AuthType::Basic;
        req.basic_user = "{{user}}".to_owned();
        req.basic_pass = "{{pass}}".to_owned();
        assert_eq!(
            header(&req),
            Some(("authorization".to_owned(), "Basic Ym9iOnB3".to_owned()))
        );

        req.auth_type = AuthType::Cookie;
        req.cookie_string = "sid={{sid}}".to_owned();
        assert_eq!(
            header(&req),
            Some(("cookie".to_owned(), "sid=s1".to_owned()))
        );

        req.auth_type = AuthType::Bearer;
        req.bearer_token = "{{missing}}".to_owned();
        let empty = env_with(&[("missing", "")]);
        assert!(
            auth_header(&req.resolve(Some(&empty)).auth)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_api_key_without_a_value_sends_no_header() {
        let mut req = SavedRequest::new_in("c".to_owned(), "r".to_owned());
        req.auth_type = AuthType::ApiKey;
        req.api_key_name = "X-Api-Key".to_owned();
        assert!(auth_header(&req.resolve(None).auth).unwrap().is_none());
        req.api_key_value = "k".to_owned();
        assert!(auth_header(&req.resolve(None).auth).unwrap().is_some());
    }

    #[test]
    fn basic_auth_with_an_empty_user_is_sent() {
        let mut req = SavedRequest::new_in("c".to_owned(), "r".to_owned());
        req.auth_type = AuthType::Basic;
        req.basic_pass = "PAT".to_owned();
        let (name, value) = auth_header(&req.resolve(None).auth).unwrap().unwrap();
        assert_eq!(
            (name.as_str(), value.to_str().unwrap()),
            ("authorization", "Basic OlBBVA==")
        );
    }

    #[test]
    fn a_bad_auth_value_names_the_header_not_the_secret() {
        let mut req = SavedRequest::new_in("c".to_owned(), "r".to_owned());
        req.auth_type = AuthType::Bearer;
        req.bearer_token = "secret\nvalue".to_owned();
        let err = auth_header(&req.resolve(None).auth)
            .unwrap_err()
            .to_string();
        assert_eq!(err, "Invalid value for header authorization");
    }
}
