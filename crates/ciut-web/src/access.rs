//! Decides who may use the server.
//!
//! The token keeps other people out. The checks of `Host` and `Origin` keep out other web pages
//! that are open in the browser of the user, which already has the token as a cookie.

use std::{net::IpAddr, sync::Arc};

use axum::{
    Form,
    extract::{Query, Request, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{
            CACHE_CONTROL, CONTENT_SECURITY_POLICY, COOKIE, HOST, ORIGIN, REFERRER_POLICY,
            SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
        },
        uri::Authority,
    },
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::{error::Refused, store::App};

const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'self'; \
    frame-ancestors 'none'";
/// Has its style inside, because a request for a style sheet would need the token.
const LOGIN_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
    form-action 'self'; frame-ancestors 'none'";

pub struct Access {
    token: String,
    /// Browsers send a cookie to all ports of a computer, so two servers need two names.
    cookie: String,
    /// Whether other computers can connect.
    network: bool,
    /// Extra names of this server, such as the one of a reverse proxy.
    hosts: Vec<String>,
}

#[derive(Default, Deserialize)]
pub struct Login {
    token: Option<String>,
}

impl Access {
    pub fn new(port: u16, network: bool, hosts: Vec<String>) -> std::io::Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(std::io::Error::other)?;
        Ok(Self {
            token: random.iter().map(|byte| format!("{byte:02x}")).collect(),
            cookie: format!("ciut-{port}"),
            network,
            hosts,
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Takes the same time for every wrong token of the right length.
    fn is_token(&self, text: &str) -> bool {
        let differences = |other: &str| {
            let pairs = self.token.bytes().zip(other.bytes());
            pairs.fold(0, |all, (a, b)| all | (a ^ b))
        };
        text.len() == self.token.len() && differences(text) == 0
    }

    fn has_cookie(&self, headers: &HeaderMap) -> bool {
        headers
            .get_all(COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|cookies| cookies.split(';'))
            .filter_map(|cookie| cookie.trim().split_once('='))
            .any(|(name, value)| name == self.cookie && self.is_token(value))
    }

    /// A page can point its own domain to this server (DNS rebinding), but then `Host` has the
    /// name of that domain. An address made of numbers cannot be redirected like that.
    fn knows_host(&self, host: &Authority) -> bool {
        let name = host.host();
        match name.trim_matches(['[', ']']).parse::<IpAddr>() {
            Ok(address) => self.network || address.is_loopback(),
            Err(_) => name.eq_ignore_ascii_case("localhost") || self.is_extra_host(name),
        }
    }

    fn is_extra_host(&self, name: &str) -> bool {
        self.hosts
            .iter()
            .any(|host| host.eq_ignore_ascii_case(name))
    }

    /// Browsers send `Origin` with every request that changes something.
    fn knows_origin(&self, origin: &HeaderValue, host: &Authority) -> bool {
        let authority = origin.to_str().ok().and_then(|origin| {
            let name = origin
                .strip_prefix("http://")
                .or(origin.strip_prefix("https://"))?;
            name.parse::<Authority>().ok()
        });
        authority.is_some_and(|origin| {
            // A reverse proxy may replace `Host`, but not `Origin`.
            origin == *host || self.is_extra_host(origin.host())
        })
    }

    fn check_source(&self, headers: &HeaderMap) -> Result<(), Refused> {
        let forbidden = |code, message| Refused::new(StatusCode::FORBIDDEN, code, message);
        let host = headers
            .get(HOST)
            .and_then(|host| host.to_str().ok()?.parse::<Authority>().ok())
            .filter(|host| self.knows_host(host))
            .ok_or_else(|| {
                forbidden(
                    "unknown_host",
                    "unknown server name, start Ciut with --allow-host to use it",
                )
            })?;
        match headers.get(ORIGIN) {
            Some(origin) if !self.knows_origin(origin, &host) => Err(forbidden(
                "unknown_origin",
                "requests from other web pages are not allowed",
            )),
            _ => Ok(()),
        }
    }

    /// Replaces the address with the token, so it does not stay in the history of the browser.
    fn log_in(&self, token: &str) -> Response {
        if !self.is_token(token) {
            return login_page(true);
        }
        let cookie = format!(
            "{}={}; Path=/; HttpOnly; SameSite=Strict",
            self.cookie, self.token
        );
        ([(SET_COOKIE, cookie)], Redirect::to("/")).into_response()
    }
}

/// Runs before every other code, so nothing can forget the checks.
pub async fn guard(
    State(app): State<Arc<App>>,
    Query(login): Query<Login>,
    request: Request,
    next: Next,
) -> Response {
    let access = &app.access;
    let is_page = request.uri().path() == "/" && request.method() == Method::GET;
    let is_login = request.uri().path() == "/login" && request.method() == Method::POST;
    let mut response = match (access.check_source(request.headers()), login.token) {
        (Err(refused), _) => refused.into_response(),
        (Ok(()), Some(token)) if is_page => access.log_in(&token),
        _ if is_login || access.has_cookie(request.headers()) => next.run(request).await,
        _ if is_page => login_page(false),
        _ => Refused::new(StatusCode::UNAUTHORIZED, "no_token", "the token is missing")
            .into_response(),
    };

    let headers = response.headers_mut();
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    set(X_CONTENT_TYPE_OPTIONS, "nosniff");
    // With "no-referrer", browsers would send "Origin: null" for the login form.
    set(REFERRER_POLICY, "same-origin");
    set(CACHE_CONTROL, "no-store");
    headers
        .entry(CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(PAGE_POLICY));
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

pub async fn log_in(State(app): State<Arc<App>>, Form(login): Form<Login>) -> Response {
    app.access
        .log_in(login.token.as_deref().unwrap_or_default().trim())
}

fn login_page(wrong: bool) -> Response {
    let message = if wrong {
        "This token is not valid. Ciut makes a new one each time it starts."
    } else {
        "Open the address that Ciut shows in the terminal, or enter its token."
    };
    let page = include_str!("../page/login.html").replace("{message}", message);
    (
        StatusCode::UNAUTHORIZED,
        [(CONTENT_SECURITY_POLICY, LOGIN_POLICY)],
        Html(page),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(network: bool) -> Access {
        Access::new(8080, network, vec!["ciut.home".into()]).unwrap()
    }

    fn check(access: &Access, host: &str, origin: Option<&str>) -> bool {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, host.parse().unwrap());
        if let Some(origin) = origin {
            headers.insert(ORIGIN, origin.parse().unwrap());
        }
        access.check_source(&headers).is_ok()
    }

    #[test]
    fn knows_its_own_names() {
        let local = access(false);
        for host in [
            "127.0.0.1:8080",
            "localhost:8080",
            "[::1]:8080",
            "ciut.home",
        ] {
            assert!(check(&local, host, None), "{host}");
        }
        for host in ["example.com", "192.168.1.5:8080", "localhost.example.com"] {
            assert!(!check(&local, host, None), "{host}");
        }
        assert!(check(&access(true), "192.168.1.5:8080", None));
        assert!(!check(&access(true), "example.com:8080", None));
        assert!(local.check_source(&HeaderMap::new()).is_err());
    }

    #[test]
    fn knows_its_own_origin() {
        let access = access(false);
        let from = |origin| check(&access, "localhost:8080", Some(origin));
        assert!(from("http://localhost:8080"));
        assert!(from("https://ciut.home"));
        for origin in [
            "http://localhost:3000",
            "http://127.0.0.1:8080",
            "https://example.com",
            "null",
            "",
        ] {
            assert!(!from(origin), "{origin}");
        }
    }

    #[test]
    fn compares_the_whole_token() {
        let access = access(false);
        let token = access.token().to_owned();
        assert_eq!(token.len(), 32);
        assert!(access.is_token(&token));
        assert!(!access.is_token(&token[..31]));
        assert!(!access.is_token(&format!("{token}0")));
        assert!(!access.is_token(&"g".repeat(32)));
        assert!(!access.is_token(""));
    }
}
