use super::*;

fn secret(value: &str) -> LiveSecret {
    LiveSecret::fixed(Secret::new(value.to_owned()))
}

fn password() -> RedisCredentials {
    RedisCredentials::Password {
        username: secret("app"),
        password: secret("p@ss:/?#%"),
    }
}

fn client_certificate() -> RedisCredentials {
    RedisCredentials::ClientCertificate {
        username: secret("app"),
        cert: secret("certificate"),
        key: secret("key"),
    }
}

fn rejected(redis_url: &str, redis_credentials: RedisCredentials) -> Vec<String> {
    let config = RateLimitConfig {
        redis_url: secret(redis_url),
        redis_credentials,
        ..RateLimitConfig::default()
    };
    match config.validate() {
        Ok(()) => Vec::new(),
        Err(errors) => errors.errors().iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn only_url_credentials_accept_a_login_in_the_url() {
    const REASON: &str = "redis_url: must not carry a user or password, because \
        rate_limit.redis_credentials sets them";
    for url in [
        "rediss://app@redis:6379/",
        "rediss://:secret@redis:6379/0?protocol=resp3",
        "rediss+sentinel://app:secret@s1:26379,s2:26379/mymaster",
    ] {
        assert_eq!(rejected(url, RedisCredentials::Url), [""; 0], "{url}");
        assert_eq!(rejected(url, password()), [REASON], "{url}");
        assert_eq!(rejected(url, client_certificate()), [REASON], "{url}");
    }
    let without_login = "rediss+sentinel://s1:26379,s2:26379/mymaster";
    assert_eq!(rejected(without_login, password()), [""; 0]);
    assert_eq!(rejected(without_login, client_certificate()), [""; 0]);
}

#[test]
fn a_client_certificate_needs_a_tls_url() {
    let url = "redis+sentinel://s1:26379/mymaster";
    assert_eq!(rejected(url, password()), [""; 0]);
    assert_eq!(
        rejected(url, client_certificate()),
        ["redis_url: must be a rediss:// or rediss+sentinel:// URL for a client certificate"]
    );
}

#[test]
fn empty_credentials_are_rejected() {
    let credentials = RedisCredentials::ClientCertificate {
        username: secret(""),
        cert: secret(" "),
        key: secret("key"),
    };
    assert_eq!(
        rejected("rediss://redis/", credentials),
        [
            "redis_credentials.username: must not be empty",
            "redis_credentials.cert: must not be empty",
        ]
    );
}
