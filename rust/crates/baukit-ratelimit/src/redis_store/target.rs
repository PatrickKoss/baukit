//! Parses Redis URLs into a direct or Sentinel target.

use std::fmt;

use super::configuration_error;
use crate::RateLimitStoreError;

const SUPPORTED_SCHEMES: &str = "redis://, rediss://, redis+sentinel:// or rediss+sentinel://";

#[derive(Debug, Eq, PartialEq)]
pub(super) enum RedisTarget<'a> {
    Direct { url: &'a str, transport: Transport },
    Sentinel(SentinelTarget),
}

impl RedisTarget<'_> {
    pub(super) fn transport(&self) -> Transport {
        match self {
            Self::Direct { transport, .. } => *transport,
            Self::Sentinel(target) => target.transport,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Transport {
    Plain,
    Tls,
}

impl Transport {
    fn url_scheme(self) -> &'static str {
        match self {
            Self::Plain => "redis",
            Self::Tls => "rediss",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct SentinelTarget {
    pub(super) transport: Transport,
    pub(super) sentinels: Vec<String>,
    pub(super) master_name: String,
    pub(super) credentials: Option<NodeCredentials>,
}

#[derive(Eq, PartialEq)]
pub(super) struct NodeCredentials {
    pub(super) username: Option<String>,
    pub(super) password: String,
}

impl fmt::Debug for NodeCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NodeCredentials")
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

pub(super) fn parse_redis_target(redis_url: &str) -> Result<RedisTarget<'_>, RateLimitStoreError> {
    let Some((scheme, remainder)) = redis_url.split_once("://") else {
        return Err(configuration_error(format!(
            "Redis URL has no scheme; expected {SUPPORTED_SCHEMES}"
        )));
    };
    match scheme {
        "redis" => Ok(RedisTarget::Direct {
            url: redis_url,
            transport: Transport::Plain,
        }),
        "rediss" if remainder.contains('#') => Err(configuration_error(
            "rediss:// URLs do not support fragments; certificate verification cannot be turned off",
        )),
        "rediss" => Ok(RedisTarget::Direct {
            url: redis_url,
            transport: Transport::Tls,
        }),
        "redis+sentinel" => {
            parse_sentinel_url(remainder, Transport::Plain).map(RedisTarget::Sentinel)
        }
        "rediss+sentinel" => {
            parse_sentinel_url(remainder, Transport::Tls).map(RedisTarget::Sentinel)
        }
        other => Err(configuration_error(format!(
            "unsupported Redis URL scheme `{other}`; expected {SUPPORTED_SCHEMES}"
        ))),
    }
}

/// Builds the URL for Sentinel nodes without TLS or credentials.
pub(super) fn sentinel_url<I, S>(
    sentinels: I,
    master_name: &str,
) -> Result<String, RateLimitStoreError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    validate_master_name(master_name)?;
    let sentinels = sentinels
        .into_iter()
        .map(|endpoint| {
            let endpoint = endpoint.as_ref();
            normalize_sentinel_endpoint(endpoint, Transport::Plain)?;
            Ok(endpoint.to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    if sentinels.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel configuration requires at least one sentinel host",
        ));
    }
    Ok(format!(
        "redis+sentinel://{}/{master_name}",
        sentinels.join(",")
    ))
}

fn parse_sentinel_url(
    remainder: &str,
    transport: Transport,
) -> Result<SentinelTarget, RateLimitStoreError> {
    if remainder.contains(['?', '#']) {
        return Err(configuration_error(
            "Redis Sentinel URLs do not support query strings or fragments",
        ));
    }
    let Some((authority, master_name)) = remainder.split_once('/') else {
        return Err(configuration_error(
            "Redis Sentinel URL must end with a non-empty /<master-name>",
        ));
    };
    let (credentials, authority) = match authority.rsplit_once('@') {
        Some((userinfo, hosts)) => (Some(parse_node_credentials(userinfo)?), hosts),
        None => (None, authority),
    };
    if master_name.contains('/') {
        return Err(configuration_error(
            "Redis Sentinel URLs support only one master-name path segment; database paths are unsupported",
        ));
    }
    validate_master_name(master_name)?;
    let sentinels = authority
        .split(',')
        .map(|endpoint| {
            normalize_sentinel_endpoint(endpoint, transport)?;
            Ok(endpoint.to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    if sentinels.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel URL requires at least one sentinel host",
        ));
    }
    Ok(SentinelTarget {
        transport,
        sentinels,
        master_name: master_name.to_owned(),
        credentials,
    })
}

fn parse_node_credentials(userinfo: &str) -> Result<NodeCredentials, RateLimitStoreError> {
    if userinfo.contains(['@', '/', ',', '%', '?', '#'])
        || userinfo.chars().any(char::is_whitespace)
    {
        return Err(configuration_error(
            "Redis Sentinel URL credentials must not contain @ / , % ? # or whitespace",
        ));
    }
    let Some((username, password)) = userinfo.split_once(':') else {
        return Err(configuration_error(
            "Redis Sentinel URL credentials must be user:password@ or :password@",
        ));
    };
    if password.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel URL credentials require a non-empty password",
        ));
    }
    Ok(NodeCredentials {
        username: (!username.is_empty()).then(|| username.to_owned()),
        password: password.to_owned(),
    })
}

pub(super) fn normalize_sentinel_endpoint(
    endpoint: &str,
    transport: Transport,
) -> Result<String, RateLimitStoreError> {
    if endpoint.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel configuration contains an empty sentinel host",
        ));
    }
    if endpoint.trim() != endpoint
        || endpoint.contains(['/', '@', '?', '#', ','])
        || endpoint.chars().any(char::is_whitespace)
    {
        return Err(configuration_error(format!(
            "invalid Redis Sentinel endpoint `{endpoint}`; expected unauthenticated host:port"
        )));
    }

    let (host, port) = if let Some(bracketed) = endpoint.strip_prefix('[') {
        let Some((host, port)) = bracketed.split_once("]:") else {
            return Err(configuration_error(format!(
                "invalid Redis Sentinel endpoint `{endpoint}`; expected [IPv6-address]:port"
            )));
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(configuration_error(format!(
                "invalid Redis Sentinel IPv6 address in endpoint `{endpoint}`"
            )));
        }
        (host, port)
    } else {
        let Some((host, port)) = endpoint.rsplit_once(':') else {
            return Err(configuration_error(format!(
                "Redis Sentinel endpoint `{endpoint}` is missing an explicit port"
            )));
        };
        if host.is_empty() || host.contains(':') {
            return Err(configuration_error(format!(
                "invalid Redis Sentinel endpoint `{endpoint}`; IPv6 addresses must be bracketed"
            )));
        }
        (host, port)
    };
    if host.is_empty() {
        return Err(configuration_error(format!(
            "Redis Sentinel endpoint `{endpoint}` has an empty host"
        )));
    }
    let port = port.parse::<u16>().map_err(|_| {
        configuration_error(format!(
            "Redis Sentinel endpoint `{endpoint}` has an invalid port"
        ))
    })?;
    if port == 0 {
        return Err(configuration_error(format!(
            "Redis Sentinel endpoint `{endpoint}` has port zero"
        )));
    }
    Ok(format!("{}://{endpoint}/", transport.url_scheme()))
}

fn validate_master_name(master_name: &str) -> Result<(), RateLimitStoreError> {
    if master_name.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel master name must not be empty",
        ));
    }
    if master_name.trim() != master_name
        || master_name.contains(['/', '?', '#', '%'])
        || master_name.chars().any(char::is_whitespace)
    {
        return Err(configuration_error(
            "Redis Sentinel master name must be one unescaped, non-whitespace path segment",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_host_sentinel_url() -> Result<(), RateLimitStoreError> {
        assert_eq!(
            parse_redis_target(
                "redis+sentinel://sentinel-1:26379,sentinel-2:26380,sentinel-3:26381/mymaster"
            )?,
            RedisTarget::Sentinel(SentinelTarget {
                transport: Transport::Plain,
                sentinels: vec![
                    "sentinel-1:26379".to_owned(),
                    "sentinel-2:26380".to_owned(),
                    "sentinel-3:26381".to_owned(),
                ],
                master_name: "mymaster".to_owned(),
                credentials: None,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_single_host_sentinel_url() -> Result<(), RateLimitStoreError> {
        assert_eq!(
            parse_redis_target("redis+sentinel://127.0.0.1:26379/mymaster")?,
            RedisTarget::Sentinel(SentinelTarget {
                transport: Transport::Plain,
                sentinels: vec!["127.0.0.1:26379".to_owned()],
                master_name: "mymaster".to_owned(),
                credentials: None,
            })
        );
        Ok(())
    }

    #[test]
    fn sentinel_urls_hold_only_valid_endpoints() -> Result<(), RateLimitStoreError> {
        let url = sentinel_url(["s1:26379", "[::1]:26380"], "mymaster")?;
        assert_eq!(url, "redis+sentinel://s1:26379,[::1]:26380/mymaster");
        parse_redis_target(&url)?;

        for sentinels in [
            vec![],
            vec!["user:secret@s1:26379"],
            vec!["s1:26379,s2:26379"],
        ] {
            sentinel_url(&sentinels, "mymaster").expect_err("invalid endpoints");
        }
        sentinel_url(["s1:26379"], "a/b").expect_err("invalid master name");
        Ok(())
    }

    #[test]
    fn rejects_missing_sentinel_master_name() {
        let error = parse_redis_target("redis+sentinel://127.0.0.1:26379/")
            .expect_err("missing master name must fail");
        assert!(error.to_string().contains("master name must not be empty"));
    }

    #[test]
    fn rejects_unknown_scheme() {
        let error = parse_redis_target("http://127.0.0.1:6379/").expect_err("unsupported scheme");
        assert!(error.to_string().contains("unsupported Redis URL scheme"));
    }

    #[test]
    fn routes_plain_redis_url_to_direct_mode() -> Result<(), RateLimitStoreError> {
        let url = "redis://user:password@127.0.0.1:6379/3";
        assert_eq!(
            parse_redis_target(url)?,
            RedisTarget::Direct {
                url,
                transport: Transport::Plain
            }
        );
        Ok(())
    }

    #[test]
    fn tls_schemes_select_tls_for_direct_and_sentinel_mode() -> Result<(), RateLimitStoreError> {
        for url in [
            "rediss://user:password@redis.internal:6379/3",
            "rediss+sentinel://user:password@s1:26379,s2:26379/mymaster",
        ] {
            assert_eq!(
                parse_redis_target(url)?.transport(),
                Transport::Tls,
                "{url}"
            );
        }
        Ok(())
    }

    #[test]
    fn no_url_turns_certificate_verification_off() {
        for url in [
            "rediss://127.0.0.1:6379/#insecure",
            "rediss+sentinel://127.0.0.1:26379/mymaster#insecure",
        ] {
            assert!(parse_redis_target(url).is_err(), "URL should fail: {url}");
        }
    }

    #[test]
    fn parses_sentinel_url_with_data_node_credentials() -> Result<(), RateLimitStoreError> {
        let RedisTarget::Sentinel(target) =
            parse_redis_target("redis+sentinel://tenant-a:s3cret@s1:26379,s2:26379/mymaster")?
        else {
            panic!("expected Sentinel target");
        };
        assert_eq!(target.sentinels, ["s1:26379", "s2:26379"]);
        assert_eq!(
            target.credentials,
            Some(NodeCredentials {
                username: Some("tenant-a".to_owned()),
                password: "s3cret".to_owned(),
            })
        );
        assert!(!format!("{target:?}").contains("s3cret"));
        Ok(())
    }

    #[test]
    fn parses_password_only_sentinel_credentials() -> Result<(), RateLimitStoreError> {
        let RedisTarget::Sentinel(target) =
            parse_redis_target("redis+sentinel://:s3cret@s1:26379/mymaster")?
        else {
            panic!("expected Sentinel target");
        };
        assert_eq!(
            target
                .credentials
                .and_then(|credentials| credentials.username),
            None
        );
        Ok(())
    }

    #[test]
    fn rejects_unsupported_sentinel_url_parts() {
        for url in [
            "redis+sentinel://user@127.0.0.1:26379/mymaster",
            "redis+sentinel://user:@127.0.0.1:26379/mymaster",
            "redis+sentinel://us%40er:pw@127.0.0.1:26379/mymaster",
            "redis+sentinel://127.0.0.1:26379/mymaster/2",
            "redis+sentinel://127.0.0.1:26379/mymaster?password=secret",
            "redis+sentinel:///mymaster",
        ] {
            assert!(parse_redis_target(url).is_err(), "URL should fail: {url}");
        }
    }
}
