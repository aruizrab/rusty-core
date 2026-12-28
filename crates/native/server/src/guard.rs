//! Who may call.
//!
//! Without the token, nobody learns anything. The names under which a request may come, and the
//! pages that may send one, are limited too. So a website cannot reach the core through the
//! browser of somebody who visits it, even if it guessed the token.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

use http::header::{AUTHORIZATION, HOST, HeaderValue, ORIGIN};
use http::request::Parts;
use subtle::ConstantTimeEq as _;
use tonic::Status;

use crate::Settings;

/// Fewer could be guessed.
const MIN_TOKEN: usize = 32;
const MAX_TOKEN: usize = 1024;

/// A secret that every client has to show.
pub struct Token(String);

/// The token cannot be used. This does not say what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidToken;

impl fmt::Display for InvalidToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a token has {MIN_TOKEN} to {MAX_TOKEN} letters, digits and signs of ASCII, without \
             spaces"
        )
    }
}

impl std::error::Error for InvalidToken {}

impl Token {
    /// Any text that is long enough and can be in a header.
    ///
    /// # Errors
    ///
    /// If it is not.
    pub fn new(text: String) -> Result<Self, InvalidToken> {
        let has_length = (MIN_TOKEN..=MAX_TOKEN).contains(&text.len());
        if has_length && text.bytes().all(|octet| octet.is_ascii_graphic()) {
            Ok(Self(text))
        } else {
            Err(InvalidToken)
        }
    }

    /// The header with which a client shows it.
    pub(crate) fn header(&self) -> HeaderValue {
        let header = HeaderValue::try_from(format!("Bearer {}", self.0));
        let mut header = header.expect("the text can be in a header");
        header.set_sensitive(true);
        header
    }

    /// Takes the same time for every wrong token of the same length.
    fn is(&self, shown: &[u8]) -> bool {
        self.0.as_bytes().ct_eq(shown).into()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// Refuses whoever may not call. Nothing else may look at the request before.
pub(crate) fn check(request: &Parts, settings: &Settings) -> Result<(), Status> {
    let host = check_host(request, &settings.names)?;
    check_origin(request, host, settings.tls.is_some())?;
    check_token(request, &settings.token)
}

/// A website can give its own name the address of this machine. Then the browser takes the core
/// for a part of the website, and only the name in the request shows it.
fn check_host<'a>(request: &'a Parts, names: &[String]) -> Result<&'a str, Status> {
    let refused = || {
        Status::permission_denied(
            "this name of the core is not in `names` of its configuration. Use its address, or \
             add the name",
        )
    };
    let mut hosts = request.headers.get_all(HOST).iter();
    let header = match (hosts.next(), hosts.next()) {
        (None, None) => None,
        (Some(host), None) => Some(host.to_str().map_err(|_| refused())?),
        _ => return Err(refused()),
    };
    // HTTP/2 has it in the address of the request, and may have it in both.
    let authority = request.uri.authority().map(http::uri::Authority::as_str);
    let host = authority.or(header).ok_or_else(refused)?;
    let is_same = header.is_none_or(|header| header.eq_ignore_ascii_case(host));
    if is_same && is_known(host, names) {
        Ok(host)
    } else {
        Err(refused())
    }
}

/// An address is always fine, because no website can choose what it means.
fn is_known(host: &str, names: &[String]) -> bool {
    if host.parse::<SocketAddr>().is_ok() || host.parse::<IpAddr>().is_ok_and(|it| it.is_ipv4()) {
        return true;
    }
    let in_brackets = host.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
    if in_brackets.is_some_and(|it| it.parse::<IpAddr>().is_ok_and(|it| it.is_ipv6())) {
        return true;
    }
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        Some(_) => return false,
        None => host,
    };
    let mut known = names.iter().map(String::as_str).chain(["localhost"]);
    known.any(|known| known.eq_ignore_ascii_case(name))
}

/// Browsers say which page sent a request. Only pages that come from the core itself may.
fn check_origin(request: &Parts, host: &str, is_encrypted: bool) -> Result<(), Status> {
    let is_own = |origin: &str| {
        let origin = origin.to_ascii_lowercase();
        let encrypted = origin.strip_prefix("https://");
        let plain = origin.strip_prefix("http://").filter(|_| !is_encrypted);
        let own = encrypted.or(plain);
        own.is_some_and(|own| own.eq_ignore_ascii_case(host))
    };
    let mut origins = request.headers.get_all(ORIGIN).iter();
    if origins.all(|origin| origin.to_str().is_ok_and(is_own)) {
        Ok(())
    } else {
        Err(Status::permission_denied(
            "pages of other origins may not call the core",
        ))
    }
}

fn check_token(request: &Parts, token: &Token) -> Result<(), Status> {
    let mut shown = request.headers.get_all(AUTHORIZATION).iter();
    let is_right = match (shown.next(), shown.next()) {
        (Some(shown), None) => {
            let shown = shown.as_bytes();
            let (scheme, shown) = shown.split_at_checked(7).unwrap_or((shown, b""));
            scheme.eq_ignore_ascii_case(b"bearer ") && token.is(shown)
        }
        _ => false,
    };
    if is_right {
        Ok(())
    } else {
        Err(Status::unauthenticated(
            "every call needs the token of the core, as `Authorization: Bearer <token>`",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_long_and_fits_in_a_header() {
        let long = "x".repeat(MIN_TOKEN);
        assert!(Token::new(long.clone()).is_ok());
        for wrong in [
            "",
            &long[1..],
            &format!("{long} "),
            &format!("{long}\u{e9}"),
        ] {
            assert_eq!(Token::new(wrong.to_owned()).err(), Some(InvalidToken));
        }
        assert!(Token::new("x".repeat(MAX_TOKEN + 1)).is_err());
        let token = Token::new(long.clone()).expect("it is long enough");
        assert_eq!(format!("{token:?}"), "Token(..)");
        assert!(InvalidToken.to_string().contains("32 to 1024 letters"));
    }

    #[test]
    fn with_encryption_only_encrypted_pages_are_own_ones() {
        let is_own = |origin: &str, is_encrypted| {
            let request = http::Request::builder().header(ORIGIN, origin);
            let (parts, ()) = request.body(()).expect("it is valid").into_parts();
            check_origin(&parts, "core.example.org", is_encrypted).is_ok()
        };
        assert!(is_own("https://core.example.org", true));
        assert!(!is_own("http://core.example.org", true));
        assert!(is_own("http://core.example.org", false));
        // Something in between may do the encryption.
        assert!(is_own("https://core.example.org", false));
        assert!(!is_own("ftp://core.example.org", false));
        assert!(!is_own("core.example.org", false));
    }

    #[test]
    fn only_addresses_and_known_names_are_hosts() {
        let names = ["core.example.org".to_owned()];
        for host in [
            "127.0.0.1",
            "127.0.0.1:5117",
            "[::1]",
            "[::1]:5117",
            "192.0.2.1:80",
            "localhost",
            "LocalHost:5117",
            "core.example.org:443",
        ] {
            assert!(is_known(host, &names), "{host}");
        }
        for host in [
            "",
            "example.org",
            "evil.core.example.org",
            "core.example.org.",
            "core.example.org:",
            "core.example.org:x",
            "localhost.example.org",
            "127.0.0.1.example.org",
            "::1",
            "[127.0.0.1]",
            "localhost:80:80",
            "user@localhost",
        ] {
            assert!(!is_known(host, &names), "{host}");
        }
    }
}
