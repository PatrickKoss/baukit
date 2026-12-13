use super::*;

fn secret(value: &str) -> LiveSecret {
    LiveSecret::fixed(Secret::new(value.to_owned()))
}

fn config(listen_url: Option<&str>) -> DatabaseConfig {
    DatabaseConfig {
        url: secret("postgres://pooler/app"),
        listen_url: listen_url.map(secret),
        max_connections: 20,
        min_connections: 5,
        ..DatabaseConfig::default()
    }
}

fn password() -> DatabaseCredentials {
    DatabaseCredentials::Password {
        username: secret("app"),
        password: secret("p@ss:/?#%"),
    }
}

fn client_certificate() -> DatabaseCredentials {
    DatabaseCredentials::ClientCertificate {
        username: secret("app"),
        cert: secret("certificate"),
        key: secret("key"),
    }
}

fn rejected(database: &DatabaseConfig) -> Vec<String> {
    match database.validate() {
        Ok(()) => Vec::new(),
        Err(errors) => errors.errors().iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn listener_config_prefers_the_direct_url_and_one_connection() {
    let database = DatabaseConfig {
        credentials: password(),
        ..config(Some("postgres://direct/app"))
    };
    let listener = database.listener_config();
    assert_eq!(listener.url.current().expose(), "postgres://direct/app");
    assert!(listener.listen_url.is_none());
    assert!(matches!(
        listener.credentials,
        DatabaseCredentials::Password { .. }
    ));
    assert_eq!(listener.max_connections, 1);
    assert_eq!(listener.min_connections, 0);
    assert_eq!(listener.statement_timeout, DEFAULT_STATEMENT_TIMEOUT);
    listener.validate().expect("listener config is valid");
}

#[test]
fn listener_config_falls_back_to_url() {
    let listener = config(None).listener_config();
    assert_eq!(listener.url.current().expose(), "postgres://pooler/app");
}

#[test]
fn empty_and_malformed_urls_are_rejected() {
    let mut database = config(Some(" "));
    database.url = secret("not a url");
    assert_eq!(
        rejected(&database),
        ["url: must be a URL", "listen_url: must not be empty"]
    );
}

#[test]
fn only_url_credentials_accept_a_login_in_the_url() {
    const REASON: &str =
        "must not carry a user or password, because database.credentials sets them";
    for url in [
        "postgres://app@db/app",
        "postgres://app:secret@db/app",
        "postgres://:secret@db/app",
        "postgres://db/app?sslmode=verify-full&user=app",
        "postgres://db/app?password=secret",
        "postgres://db/app?p%61ssword=secret",
    ] {
        let mut database = config(None);
        database.url = secret(url);
        database.listen_url = Some(secret(url));
        assert_eq!(rejected(&database), [""; 0], "{url}");

        for credentials in [password(), client_certificate()] {
            database.credentials = credentials;
            assert_eq!(
                rejected(&database),
                [format!("url: {REASON}"), format!("listen_url: {REASON}")],
                "{url}"
            );
        }
    }
}

#[test]
fn a_certificate_in_the_url_conflicts_only_with_certificate_credentials() {
    for url in [
        "postgres://db/app?sslcert=/tls/tls.crt",
        "postgres://db/app?ssl-key=/tls/tls.key",
    ] {
        let mut database = config(None);
        database.url = secret(url);
        database.credentials = password();
        assert_eq!(rejected(&database), [""; 0], "{url}");
        database.credentials = client_certificate();
        assert_eq!(
            rejected(&database),
            [
                "url: must not set sslcert or sslkey, because database.credentials sets the certificate"
            ],
            "{url}"
        );
    }
}

#[test]
fn empty_credentials_are_rejected() {
    let mut database = config(None);
    database.credentials = DatabaseCredentials::ClientCertificate {
        username: secret(""),
        cert: secret(" "),
        key: secret("key"),
    };
    assert_eq!(
        rejected(&database),
        [
            "credentials.username: must not be empty",
            "credentials.cert: must not be empty",
        ]
    );
}
