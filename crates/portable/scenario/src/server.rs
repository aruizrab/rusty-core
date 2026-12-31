//! The configuration of the server of the control API.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;

use crate::Problem;
use crate::file::{self, Problems, Time, present};
use crate::live::{Mebibytes, check_format};
use crate::spanned::Spanned;

/// Only this machine reaches it.
const LISTEN: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5117);

/// Where the server of the control API listens, and how clients know it.
///
/// The token is in a file of its own, so this one can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerConfiguration {
    /// The address and the port. Without `tls`, no other machine can reach it.
    pub listen: SocketAddr,
    /// The names under which clients reach it, in lower case. `localhost` always works.
    pub names: Vec<String>,
    /// The file with the token that every client has to show. If absent, there is a new one for
    /// each start.
    pub token_file: Option<String>,
    /// The files for encrypted connections. If absent, they are not encrypted.
    pub tls: Option<TlsFiles>,
    /// Where it records runs, if callers may ask for that.
    pub recordings: Option<RecordingsConfiguration>,
    /// The most that one run may use, where this differs from what a core usually allows.
    pub limits: RunLimitsConfiguration,
}

/// The most that one run may use. A limit that is absent is the usual one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RunLimitsConfiguration {
    /// How many events it may have.
    pub events: Option<u64>,
    /// For how long it may play, in real time.
    pub time: Option<Duration>,
    /// How many octets of memory it may take, roughly.
    pub memory: Option<u64>,
}

/// Where a server records runs, and how much that may take. All sizes are in octets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecordingsConfiguration {
    /// Each recording is a directory in this one.
    pub directory: String,
    /// How large a recording gets before it ends.
    pub size_limit: u64,
    /// How large all that is in the directory may get.
    pub total_limit: u64,
    /// How much of the disk stays free.
    pub keep_free: u64,
}

/// The files of a server with encrypted connections, in the PEM format.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TlsFiles {
    /// The certificate of the server, and those between it and one that clients know.
    #[serde(rename = "certificate")]
    pub chain: String,
    /// The private key of the certificate.
    pub key: String,
}

impl Default for ServerConfiguration {
    fn default() -> Self {
        Self {
            listen: LISTEN,
            names: Vec::new(),
            token_file: None,
            tls: None,
            recordings: None,
            limits: RunLimitsConfiguration::default(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_field_names,
    reason = "`token` would seem to be the token itself"
)]
struct File {
    format: Spanned<u32>,
    #[serde(default, deserialize_with = "present")]
    listen: Option<Spanned<String>>,
    #[serde(default)]
    names: Vec<Spanned<String>>,
    #[serde(default, deserialize_with = "present")]
    token_file: Option<String>,
    #[serde(default, deserialize_with = "present")]
    tls: Option<TlsFiles>,
    #[serde(default, deserialize_with = "present")]
    recordings: Option<RecordingsFile>,
    #[serde(default, deserialize_with = "present")]
    limits: Option<LimitsFile>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    #[serde(default, deserialize_with = "present")]
    events: Option<Spanned<u64>>,
    #[serde(default, deserialize_with = "present")]
    time: Option<Spanned<Time>>,
    #[serde(default, deserialize_with = "present")]
    memory_mib: Option<Spanned<Mebibytes>>,
}

impl LimitsFile {
    fn into_configuration(self, problems: &mut Problems) -> RunLimitsConfiguration {
        let Self {
            events,
            time,
            memory_mib,
        } = self;
        if let Some(events) = events.as_ref().filter(|it| it.value == 0) {
            problems.add(
                events.referenced,
                "`events` has to be at least 1".to_owned(),
            );
        }
        // Clients see it in seconds.
        let is_whole = |time: Duration| !time.is_zero() && time.subsec_nanos() == 0;
        if let Some(time) = time.as_ref().filter(|it| !is_whole(it.value.0)) {
            let message = "`time` has to be a number of whole seconds, and at least one";
            problems.add(time.referenced, message.to_owned());
        }
        if let Some(memory) = memory_mib.as_ref().filter(|it| it.value.0 == 0) {
            problems.add(
                memory.referenced,
                "`memory_mib` has to be at least 1".to_owned(),
            );
        }
        RunLimitsConfiguration {
            events: events.map(|it| it.value),
            time: time.map(|it| it.value.0),
            memory: memory_mib.map(|it| octets(it.value.0)),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordingsFile {
    directory: Spanned<String>,
    #[serde(default, deserialize_with = "present")]
    size_limit_mib: Option<Spanned<Mebibytes>>,
    #[serde(default, deserialize_with = "present")]
    total_limit_mib: Option<Spanned<Mebibytes>>,
    #[serde(default, deserialize_with = "present")]
    keep_free_mib: Option<Mebibytes>,
}

impl RecordingsFile {
    fn into_configuration(self, problems: &mut Problems) -> RecordingsConfiguration {
        let limits = [
            ("size_limit_mib", self.size_limit_mib, 1024),
            ("total_limit_mib", self.total_limit_mib, 10 * 1024),
        ];
        let [size_limit, total_limit] = limits.map(|(name, limit, usual)| {
            let Some(limit) = limit else {
                return octets(usual);
            };
            if limit.value.0 == 0 {
                let message = format!("`{name}` has to be at least 1");
                problems.add(limit.referenced, message);
            }
            octets(limit.value.0)
        });
        if self.directory.value.is_empty() {
            let message = "`directory` has to name one".to_owned();
            problems.add(self.directory.referenced, message);
        }
        RecordingsConfiguration {
            directory: self.directory.value,
            size_limit,
            total_limit,
            keep_free: octets(self.keep_free_mib.map_or(1024, |Mebibytes(size)| size)),
        }
    }
}

fn octets(mebibytes: u32) -> u64 {
    u64::from(mebibytes) << 20
}

impl ServerConfiguration {
    /// Parses and validates a configuration.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every contradiction, ordered by line.
    pub fn parse(yaml: &str) -> Result<Self, Vec<Problem>> {
        let file: File = file::read(yaml).map_err(|problem| vec![problem])?;
        let mut problems = Problems::default();
        check_format(&file.format, &mut problems);
        let mut listen = LISTEN;
        if let Some(text) = &file.listen {
            if let Ok(address) = text.value.parse() {
                listen = address;
            } else {
                let message = "this has to be an address with a port, such as `127.0.0.1:5117`. \
                               Names do not work here";
                problems.add(text.referenced, message.to_owned());
            }
            if !listen.ip().to_canonical().is_loopback() && file.tls.is_none() {
                let message = format!(
                    "other machines can reach {}, so it needs `tls`. Without it, everybody on the \
                     way could read the token",
                    listen.ip()
                );
                problems.add(text.referenced, message);
            }
        }
        for name in &file.names {
            if !is_host_name(&name.value) {
                let message = "this has to be a name such as `core.example.org`, without a port. \
                               Addresses always work";
                problems.add(name.referenced, message.to_owned());
            }
        }
        let recordings = file.recordings;
        let recordings = recordings.map(|it| it.into_configuration(&mut problems));
        let limits = file.limits.unwrap_or_default();
        let limits = limits.into_configuration(&mut problems);
        problems.into_result()?;
        let names = file.names.into_iter();
        Ok(Self {
            listen,
            names: names.map(|name| name.value.to_ascii_lowercase()).collect(),
            token_file: file.token_file,
            tls: file.tls,
            recordings,
            limits,
        })
    }
}

fn is_host_name(text: &str) -> bool {
    let is_label = |label: &str| {
        let mut octets = label.bytes();
        !label.is_empty()
            && octets.all(|octet| octet.is_ascii_alphanumeric() || b"-_".contains(&octet))
    };
    text.parse::<IpAddr>().is_err() && text.split('.').all(is_label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(yaml: &str) -> Vec<String> {
        let problems = ServerConfiguration::parse(yaml).expect_err("it is wrong");
        problems.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn only_this_machine_reaches_the_default() {
        let configuration = ServerConfiguration::parse("format: 1").expect("it is valid");
        assert_eq!(configuration, ServerConfiguration::default());
        assert!(configuration.listen.ip().is_loopback());
    }

    #[test]
    fn everything_can_be_set() {
        let yaml = "format: 1\nlisten: 0.0.0.0:443\nnames: [Core.example.org]\n\
                    token_file: token\ntls: {certificate: a.pem, key: b.pem}";
        let configuration = ServerConfiguration::parse(yaml).expect("it is valid");
        assert_eq!(configuration.listen.to_string(), "0.0.0.0:443");
        assert_eq!(configuration.names, ["core.example.org"]);
        assert_eq!(configuration.token_file.as_deref(), Some("token"));
        let tls = configuration.tls.expect("it is there");
        assert_eq!((&*tls.chain, &*tls.key), ("a.pem", "b.pem"));
    }

    #[test]
    fn other_machines_need_encryption() {
        for address in [
            "0.0.0.0:1",
            "192.0.2.1:1",
            "'[::]:1'",
            "'[2001:db8::1]:1'",
            "'[::ffff:192.0.2.1]:1'",
        ] {
            let found = problems(&format!("format: 1\nlisten: {address}"));
            assert_eq!(found.len(), 1, "{address}");
            assert!(found[0].contains("it needs `tls`"), "{found:?}");
        }
        for address in ["127.0.0.5:1", "'[::1]:1'", "'[::ffff:127.0.0.1]:1'"] {
            let yaml = format!("format: 1\nlisten: {address}");
            assert!(ServerConfiguration::parse(&yaml).is_ok(), "{address}");
        }
    }

    #[test]
    fn it_listens_at_an_address() {
        for text in ["localhost:5117", "127.0.0.1", "':5117'", "'::1:5117'", "''"] {
            let found = problems(&format!("format: 1\nlisten: {text}"));
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert!(found[0].contains("an address with a port"), "{found:?}");
        }
    }

    #[test]
    fn names_are_only_names() {
        let yaml = "format: 2\nnames: [a.b:80, 'http://a.b', 192.0.2.1, '', a..b, '*.a', a-1.b]";
        let found = problems(yaml);
        assert_eq!(found.len(), 7, "{found:?}");
        assert!(found[0].contains("format 2 is not supported"), "{found:?}");
    }

    #[test]
    fn it_records_only_where_somebody_says() {
        let parse = |recordings: &str| {
            let yaml = format!("format: 1\nrecordings: {recordings}");
            let configuration = ServerConfiguration::parse(&yaml).expect("it is valid");
            configuration.recordings.expect("they are there")
        };
        let usual = parse("{directory: runs}");
        let expected = RecordingsConfiguration {
            directory: "runs".to_owned(),
            size_limit: 1 << 30,
            total_limit: 10 << 30,
            keep_free: 1 << 30,
        };
        assert_eq!(usual, expected);
        let all = "{directory: /runs, size_limit_mib: 2, total_limit_mib: 3, keep_free_mib: 0}";
        let expected = RecordingsConfiguration {
            directory: "/runs".to_owned(),
            size_limit: 2 << 20,
            total_limit: 3 << 20,
            keep_free: 0,
        };
        assert_eq!(parse(all), expected);
        let nowhere = problems("format: 1\nrecordings: {size_limit_mib: 1}");
        assert!(nowhere[0].contains("directory"), "{nowhere:?}");
        let empty = problems("format: 1\nrecordings: {directory: ''}");
        assert!(
            empty[0].contains("`directory` has to name one"),
            "{empty:?}"
        );
        let nothing = "{directory: runs, size_limit_mib: 0, total_limit_mib: 0}";
        let found = problems(&format!("format: 1\nrecordings: {nothing}"));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("`size_limit_mib` has to be at least 1"));
        assert!(found[1].contains("`total_limit_mib` has to be at least 1"));
    }

    #[test]
    fn a_run_can_be_limited() {
        let parse = |limits: &str| {
            let yaml = format!("format: 1\nlimits: {limits}");
            ServerConfiguration::parse(&yaml)
                .expect("it is valid")
                .limits
        };
        let expected = RunLimitsConfiguration {
            events: Some(5),
            time: Some(Duration::from_secs(120)),
            memory: Some(3 << 20),
        };
        assert_eq!(parse("{events: 5, time: 2min, memory_mib: 3}"), expected);
        assert_eq!(parse("{}"), RunLimitsConfiguration::default());
        for time in ["0s", "1500ms"] {
            let found = problems(&format!(
                "format: 1\nlimits: {{events: 0, time: {time}, memory_mib: 0}}"
            ));
            assert_eq!(found.len(), 3, "{found:?}");
            assert!(found[0].contains("`events` has to be at least 1"));
            assert!(found[1].contains("a number of whole seconds"));
            assert!(found[2].contains("`memory_mib` has to be at least 1"));
        }
        let unknown = problems("format: 1\nlimits: {phones: 1}");
        assert!(unknown[0].contains("unknown field `phones`"), "{unknown:?}");
    }
}
