//! Parses Redis URLs into a direct or Sentinel target.

use std::fmt;

use super::configuration_error;
use crate::RateLimitStoreError;

#[derive(Debug, Eq, PartialEq)]
pub(super) enum RedisTarget<'a> {
    Direct(&'a str),
    Sentinel(SentinelTarget),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct SentinelTarget {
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
        return Err(configuration_error(
            "Redis URL must use the redis:// or redis+sentinel:// scheme",
        ));
    };
    match scheme {
        "redis" => Ok(RedisTarget::Direct(redis_url)),
        "redis+sentinel" => parse_sentinel_url(remainder).map(RedisTarget::Sentinel),
        other => Err(configuration_error(format!(
            "unsupported Redis URL scheme `{other}`; expected redis:// or redis+sentinel://"
        ))),
    }
}

fn parse_sentinel_url(remainder: &str) -> Result<SentinelTarget, RateLimitStoreError> {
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
            normalize_sentinel_endpoint(endpoint)?;
            Ok(endpoint.to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    if sentinels.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel URL requires at least one sentinel host",
        ));
    }
    Ok(SentinelTarget {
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

pub(super) fn normalize_sentinel_endpoint(endpoint: &str) -> Result<String, RateLimitStoreError> {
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
    Ok(format!("redis://{endpoint}/"))
}

pub(super) fn validate_master_name(master_name: &str) -> Result<(), RateLimitStoreError> {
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
                sentinels: vec!["127.0.0.1:26379".to_owned()],
                master_name: "mymaster".to_owned(),
                credentials: None,
            })
        );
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
        let error = parse_redis_target("rediss+sentinel://127.0.0.1:26379/mymaster")
            .expect_err("unsupported TLS Sentinel scheme must fail");
        assert!(error.to_string().contains("unsupported Redis URL scheme"));
    }

    #[test]
    fn routes_plain_redis_url_to_direct_mode() -> Result<(), RateLimitStoreError> {
        let url = "redis://user:password@127.0.0.1:6379/3";
        assert_eq!(parse_redis_target(url)?, RedisTarget::Direct(url));
        Ok(())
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
