use std::fs;

use super::TestDirectory;
use crate::{ConfigLoader, Environment, LoadError};

const DEPLOYED: [Environment; 3] = [
    Environment::Testing,
    Environment::Staging,
    Environment::Production,
];
const REMOTE_DATABASE: &str = "postgres://app:secret-pass@db.internal:5432/app";

fn load(
    environment: Environment,
    settings: &str,
    configure: impl Fn(ConfigLoader) -> ConfigLoader,
) -> Result<(), LoadError> {
    let directory = TestDirectory::new();
    let file = directory.path().join("settings.toml");
    fs::write(&file, settings).expect("write settings");
    let loader = ConfigLoader::new("backing_address", environment)
        .expect("loader")
        .without_dotenv()
        .local_file(file);
    configure(loader).load::<()>().map(drop)
}

fn database(url: &str) -> String {
    format!("[database]\nurl = \"{url}\"\n")
}

fn redis(url: &str) -> String {
    format!("[rate_limit]\nredis_url = \"{url}\"\n")
}

fn assert_refused(settings: &str, path: &str) {
    for environment in DEPLOYED {
        let message = load(environment, settings, |loader| loader)
            .expect_err(settings)
            .to_string();
        assert!(
            message.contains(&format!(
                "(1 error(s))\n- {path}: must not point at this host"
            )),
            "{message}"
        );
        assert!(!message.contains("secret-pass"), "{message}");
    }
    load(Environment::Local, settings, |loader| loader).expect("local accepts it");
}

#[test]
fn a_database_on_this_host_starts_only_in_local() {
    for url in [
        "postgres://localhost/app",
        "postgres://app:secret-pass@LOCALHOST:5432/app",
        "postgres://127.0.0.1/app",
        "postgres://127.8.9.1:5432/app",
        "postgres://[::1]:5432/app",
        "postgres://[::ffff:127.0.0.1]/app",
        "postgres:///app",
        "postgres://db.internal/app?host=localhost",
    ] {
        assert_refused(&database(url), "database.url");
    }
}

#[test]
fn a_redis_on_this_host_starts_only_in_local() {
    for url in [
        "redis://localhost",
        "redis://127.0.0.1/",
        "redis://app:secret-pass@127.1.2.3:6379/0",
        "rediss://[::1]:6380",
        "redis+sentinel://redis-0.internal:26379,localhost:26379/mymaster",
        "redis://",
    ] {
        assert_refused(&redis(url), "rate_limit.redis_url");
    }
}

#[test]
fn a_listen_url_on_this_host_is_refused_beside_a_remote_database() {
    let settings = format!(
        "{}listen_url = \"postgres://localhost/app\"\n",
        database(REMOTE_DATABASE)
    );
    assert_refused(&settings, "database.listen_url");
}

#[test]
fn addresses_of_other_hosts_start_everywhere() {
    for settings in [
        database(REMOTE_DATABASE),
        database("postgres://localhost.example.com/app"),
        database("postgres://10.0.0.1/app"),
        redis("redis+sentinel://redis-0.internal:26379,redis-1.internal:26379/mymaster"),
        redis("rediss://app:p@redis.internal:6379"),
    ] {
        for environment in DEPLOYED {
            load(environment, &settings, |loader| loader).expect(&settings);
        }
    }
}

#[test]
fn a_reason_allows_a_proxy_beside_the_process() {
    let settings = database("postgres://127.0.0.1:5432/app");
    load(Environment::Production, &settings, |loader| {
        loader.allow_outside_local("database.url", "the database proxy runs in the same pod")
    })
    .expect("allowed with a reason");

    let error = load(Environment::Production, &settings, |loader| {
        loader.allow_outside_local("database.url", " ")
    })
    .expect_err("blank reason");
    assert!(error.to_string().contains("without a reason"), "{error}");
}

#[test]
fn a_process_names_the_addresses_it_cannot_start_without() {
    let requires = |loader: ConfigLoader| loader.requires_database().requires_redis();
    for environment in DEPLOYED {
        let error = load(environment, "", requires).expect_err("nothing is set");
        let message = error.to_string();
        for path in ["database.url", "rate_limit.redis_url"] {
            assert!(
                message.contains(&format!("{path}: must be set outside local")),
                "{message}"
            );
        }
        load(environment, "", |loader| loader).expect("a process without backing services");
    }
    load(Environment::Local, "", requires).expect("local uses the defaults");
    let error = load(Environment::Production, "", |loader| {
        loader.requires_redis().allow_outside_local(
            "rate_limit.redis_url",
            "the Redis proxy runs in the same pod",
        )
    })
    .expect_err("a reason allows this host, not a missing address");
    assert!(
        error
            .to_string()
            .contains("rate_limit.redis_url: must be set outside local"),
        "{error}"
    );
    load(
        Environment::Production,
        &redis("redis://127.0.0.1:6379"),
        |loader| {
            loader.requires_redis().allow_outside_local(
                "rate_limit.redis_url",
                "the Redis proxy runs in the same pod",
            )
        },
    )
    .expect("a reason allows an address on this host");
}

#[test]
fn a_database_section_without_a_url_is_missing_its_address() {
    let error = load(
        Environment::Production,
        "[database]\nmax_connections = 3\n",
        |loader| loader,
    )
    .expect_err("no address");
    assert!(
        error
            .to_string()
            .contains("database.url: must be set outside local"),
        "{error}"
    );
}
