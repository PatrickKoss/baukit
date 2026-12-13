use std::{
    io::{ErrorKind, Write as _},
    os::unix::fs::symlink,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

use super::*;

const USERNAME: &str = "LIVE_APP__DATABASE_LOGIN__USERNAME";
const PASSWORD: &str = "LIVE_APP__DATABASE_LOGIN__PASSWORD";
const API_KEY: &str = "LIVE_APP__API_KEY";
const PLAIN: &str = "LIVE_APP__PLAIN";
const LIMIT: &str = "LIVE_APP__LIMIT";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct LiveConfig {
    limit: usize,
    #[serde(skip_serializing)]
    plain: Option<Secret<String>>,
    #[serde(skip_serializing)]
    api_key: Option<LiveSecret>,
    #[serde(skip_serializing)]
    database_login: Option<Login>,
    #[serde(flatten, skip_serializing)]
    flattened: Flattened,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: LiveSecret,
    password: LiveSecret,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Flattened {
    webhook: Option<LiveSecret>,
    client_auth: Option<ClientAuth>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum ClientAuth {
    ClientSecretBasic { client_secret: LiveSecret },
    None,
}

impl Validate for LiveConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        match &self.api_key {
            Some(key) if !key.current().expose().starts_with("key-") => {
                Err(ValidationErrors::new(vec![ValidationError::new(
                    "api_key",
                    format!("{} has no key- prefix", key.current().expose()),
                )]))
            }
            _ => Ok(()),
        }
    }
}

/// A Secret volume that changes the way kubelet changes it.
struct Volume {
    directory: TestDirectory,
    versions: std::cell::Cell<u32>,
}

impl Volume {
    fn mount(files: &[(&str, &str)]) -> Self {
        let volume = Self {
            directory: TestDirectory::new(),
            versions: std::cell::Cell::new(0),
        };
        volume.swap(files);
        for (name, _) in files {
            symlink(format!("..data/{name}"), volume.path().join(name)).expect("link file");
        }
        volume
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    fn current(&self) -> PathBuf {
        self.path()
            .join(fs::read_link(self.path().join("..data")).expect("version link"))
    }

    fn swap(&self, files: &[(&str, &str)]) {
        let number = self.versions.get() + 1;
        self.versions.set(number);
        swap_version(self.path(), &format!("..version_{number}"), files);
    }

    fn update(&self, files: &[(&str, &str)]) {
        let old = self.current();
        self.swap(files);
        fs::remove_dir_all(old).expect("remove old version");
    }
}

/// Writes a new version, swaps `..data` to it, and leaves the old version in place.
fn swap_version(volume: &Path, version: &str, files: &[(&str, &str)]) {
    fs::create_dir(volume.join(version)).expect("create version");
    for (name, value) in files {
        fs::write(volume.join(version).join(name), value).expect("write file");
    }
    symlink(version, volume.join("..data_tmp")).expect("link new version");
    fs::rename(volume.join("..data_tmp"), volume.join("..data")).expect("swap");
}

fn loader(directory: &Path) -> ConfigLoader {
    ConfigLoader::new("live-app", Environment::Local)
        .expect("valid loader")
        .without_local_file()
        .without_dotenv()
        .secrets_dir(directory)
}

fn load(directory: &Path) -> (LiveConfig, SecretReloader) {
    let (config, reloader) = loader(directory).load_reloadable().expect("valid config");
    (config.product, reloader)
}

fn changed(names: &[&str]) -> PollOutcome {
    PollOutcome::Changed(names.iter().map(|&name| name.to_owned()).collect())
}

fn group(login: &Login) -> LiveSecretGroup<2> {
    LiveSecretGroup::new([login.username.clone(), login.password.clone()]).expect("one source")
}

#[test]
fn a_poll_publishes_changed_files_to_every_clone() {
    let volume = Volume::mount(&[(API_KEY, "key-1"), (USERNAME, "app"), (PASSWORD, "one")]);
    let (config, reloader) = load(volume.path());
    let key = config.api_key.clone().expect("api key");
    let login = config.database_login.expect("login");
    assert_eq!(reloader.secret_names(), [API_KEY, PASSWORD, USERNAME]);
    assert_eq!(reloader.poll(), PollOutcome::Unchanged);

    let before = key.current();
    volume.update(&[(API_KEY, "key-2"), (USERNAME, "app"), (PASSWORD, "one")]);
    assert_eq!(reloader.poll(), changed(&[API_KEY]));
    assert_eq!((before.expose(), before.generation()), ("key-1", 0));
    assert_eq!(key.current().expose(), "key-2");
    assert_eq!(key.current().generation(), 1);
    assert_eq!(group(&login).current().generation(), 0);

    volume.update(&[(API_KEY, "key-2"), (USERNAME, "app"), (PASSWORD, "two")]);
    assert_eq!(reloader.poll(), changed(&[PASSWORD]));
    assert_eq!(key.current().generation(), 1);
    assert_eq!(group(&login).current().expose(), ["app", "two"]);
    assert_eq!(group(&login).current().generation(), 2);
    assert_eq!(reloader.poll(), PollOutcome::Unchanged);
}

/// Replaces the password of the current version, which a poll reads first, by a pipe. The
/// poll blocks on it until the returned thread has run `swap`.
fn swap_during_the_first_read<'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    volume: &Volume,
    swap: impl FnOnce() + Send + 'scope,
) {
    let pipe = volume.current().join(PASSWORD);
    fs::remove_file(&pipe).expect("remove password");
    let made = Command::new("mkfifo").arg(&pipe).status().expect("mkfifo");
    assert!(made.success());
    scope.spawn(move || {
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .open(&pipe)
            .expect("the poll opens the pipe");
        swap();
        writer.write_all(b"old-password").expect("write password");
    });
}

const OLD_LOGIN: [(&str, &str); 2] = [(USERNAME, "old-user"), (PASSWORD, "old-password")];
const NEW_LOGIN: [(&str, &str); 2] = [(USERNAME, "new-user"), (PASSWORD, "new-password")];

#[test]
fn a_swap_between_two_reads_never_mixes_versions() {
    let volume = Volume::mount(&OLD_LOGIN);
    let (config, reloader) = load(volume.path());
    let login = group(&config.database_login.expect("login"));

    let path = volume.path().to_owned();
    thread::scope(|scope| {
        swap_during_the_first_read(scope, &volume, || {
            swap_version(&path, "..version_new", &NEW_LOGIN);
        });
        assert_eq!(reloader.poll(), PollOutcome::Unchanged);
    });
    assert_eq!(login.current().expose(), ["old-user", "old-password"]);

    assert_eq!(reloader.poll(), changed(&[PASSWORD, USERNAME]));
    assert_eq!(login.current().expose(), ["new-user", "new-password"]);
}

#[test]
fn a_version_deleted_during_a_poll_is_read_again_from_the_new_one() {
    let volume = Volume::mount(&OLD_LOGIN);
    let (config, reloader) = load(volume.path());
    let login = group(&config.database_login.expect("login"));

    let (path, old) = (volume.path().to_owned(), volume.current());
    thread::scope(|scope| {
        swap_during_the_first_read(scope, &volume, || {
            swap_version(&path, "..version_new", &NEW_LOGIN);
            fs::remove_dir_all(old).expect("remove old version");
        });
        assert_eq!(reloader.poll(), changed(&[PASSWORD, USERNAME]));
    });
    assert_eq!(login.current().expose(), ["new-user", "new-password"]);
}

#[test]
fn readers_never_see_a_torn_pair() {
    const ROTATIONS: u64 = 300;
    let volume = Volume::mount(&[(USERNAME, "0"), (PASSWORD, "0")]);
    let (config, reloader) = load(volume.path());
    let login = group(&config.database_login.expect("login"));
    let done = AtomicBool::new(false);

    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut last = 0;
                while !done.load(Ordering::Relaxed) {
                    let current = login.current();
                    let [username, password] = current.expose();
                    assert_eq!(username, password);
                    assert_eq!(username, current.generation().to_string());
                    assert!(current.generation() >= last);
                    last = current.generation();
                }
            });
        }
        for rotation in 1..=ROTATIONS {
            let value = rotation.to_string();
            volume.update(&[(USERNAME, &value), (PASSWORD, &value)]);
            assert_eq!(reloader.poll(), changed(&[PASSWORD, USERNAME]));
        }
        done.store(true, Ordering::Relaxed);
    });
    assert_eq!(login.current().generation(), ROTATIONS);
}

#[test]
fn broken_files_keep_every_old_value() {
    let volume = Volume::mount(&[(API_KEY, "key-1"), (USERNAME, "app"), (PASSWORD, "one")]);
    let (config, reloader) = load(volume.path());
    let key = config.api_key.expect("api key");
    let login = group(&config.database_login.expect("login"));
    let file = |kind| RejectReason::File {
        name: API_KEY.to_owned(),
        kind,
    };
    let assert_kept = |reason: RejectReason| {
        let outcome = reloader.poll();
        assert!(!format!("{outcome:?} {reason}").contains("hunter2"));
        assert_eq!(outcome, PollOutcome::Rejected(reason));
        assert_eq!(key.current().expose(), "key-1");
        assert_eq!(login.current().expose(), ["app", "one"]);
    };
    let rotated = [(USERNAME, "app"), (PASSWORD, "two")];

    volume.update(&rotated);
    assert_kept(file(ErrorKind::NotFound));

    for blank in ["", "\n"] {
        volume.update(&[rotated[0], rotated[1], (API_KEY, blank)]);
        assert_kept(RejectReason::Empty {
            name: API_KEY.to_owned(),
        });
    }

    fs::write(volume.current().join(API_KEY), b"hunter2\xff").expect("write binary");
    assert_kept(file(ErrorKind::InvalidData));

    volume.update(&[rotated[0], rotated[1], (API_KEY, "hunter2")]);
    assert_kept(RejectReason::Validation {
        paths: vec!["product.api_key".to_owned()],
    });

    fs::remove_file(volume.current().join(API_KEY)).expect("remove file");
    fs::create_dir(volume.current().join(API_KEY)).expect("create directory");
    assert_kept(file(ErrorKind::IsADirectory));

    volume.update(&[rotated[0], rotated[1], (API_KEY, "key-2")]);
    assert_eq!(reloader.poll(), changed(&[API_KEY, PASSWORD]));
    assert_eq!(key.current().expose(), "key-2");
    assert_eq!(key.current().generation(), 1);
}

#[test]
fn settings_and_plain_secrets_keep_their_startup_value() {
    let directory = TestDirectory::new();
    let write = |name: &str, value: &str| {
        fs::write(directory.path().join(name), value).expect("write file");
    };
    for (name, value) in [(API_KEY, "key-1"), (PLAIN, "plain"), (LIMIT, "3")] {
        write(name, value);
    }
    let (config, reloader) = load(directory.path());
    assert_eq!(reloader.secret_names(), [API_KEY]);
    assert_eq!(config.plain.expect("plain").expose(), "plain");
    assert_eq!(config.limit, 3);

    write(LIMIT, "not a number");
    fs::remove_file(directory.path().join(PLAIN)).expect("remove file");
    write(USERNAME, "a user without a password");
    assert_eq!(reloader.poll(), PollOutcome::Unchanged);
    write(API_KEY, "key-2");
    assert_eq!(reloader.poll(), changed(&[API_KEY]));
}

#[test]
fn flattened_and_tagged_sections_reload() {
    let files = |secret| {
        [
            ("LIVE_APP__WEBHOOK", "same"),
            ("LIVE_APP__CLIENT_AUTH__METHOD", "client_secret_basic"),
            ("LIVE_APP__CLIENT_AUTH__CLIENT_SECRET", secret),
            (PLAIN, "same"),
        ]
    };
    let volume = Volume::mount(&files("same"));
    let (config, reloader) = load(volume.path());
    let Some(ClientAuth::ClientSecretBasic { client_secret }) = config.flattened.client_auth else {
        panic!("expected a client secret");
    };
    assert_eq!(client_secret.current().expose(), "same");

    volume.update(&files("new"));
    assert_eq!(
        reloader.poll(),
        changed(&["LIVE_APP__CLIENT_AUTH__CLIENT_SECRET"])
    );
    assert_eq!(client_secret.current().expose(), "new");
    let webhook = config.flattened.webhook.expect("webhook");
    assert_eq!(webhook.current().expose(), "same");
}

#[test]
fn a_reread_publishes_at_once_and_the_next_poll_reports_it() {
    let volume = Volume::mount(&[(API_KEY, "key-1")]);
    let (config, reloader) = load(volume.path());
    let key = config.api_key.expect("api key");
    volume.update(&[(API_KEY, "key-2")]);

    assert_eq!(key.reread(), changed(&[API_KEY]));
    assert_eq!(key.current().expose(), "key-2");
    assert_eq!(key.reread(), PollOutcome::Unchanged);
    assert_eq!(reloader.poll(), changed(&[API_KEY]));
    assert_eq!(reloader.poll(), PollOutcome::Unchanged);
}

#[test]
fn a_value_from_the_environment_never_changes() {
    let directory = TestDirectory::new();
    fs::write(directory.path().join(API_KEY), "key-file").expect("write file");
    let path = directory.path().to_str().expect("UTF-8 path");
    run_env_helper(
        "live_secrets::environment_helper",
        &[("LIVE_APP_SECRETS_DIR", path), (API_KEY, "key-environment")],
    );
}

#[test]
fn environment_helper() {
    let Some(directory) = std::env::var_os("LIVE_APP_SECRETS_DIR") else {
        return;
    };
    let (config, reloader) = ConfigLoader::new("live-app", Environment::Local)
        .expect("valid loader")
        .without_local_file()
        .without_dotenv()
        .load_reloadable::<LiveConfig>()
        .expect("valid config");
    let key = config.product.api_key.expect("api key");
    fs::write(Path::new(&directory).join(API_KEY), "key-changed").expect("write file");
    assert!(reloader.secret_names().is_empty());
    assert_eq!(reloader.poll(), PollOutcome::Unchanged);
    assert_eq!(key.current().expose(), "key-environment");
}

#[test]
fn a_broken_secret_stops_the_startup() {
    for (value, expected) in [("", "must not be empty"), ("hunter2", "key- prefix")] {
        let volume = Volume::mount(&[(API_KEY, value)]);
        let error = loader(volume.path())
            .load_reloadable::<LiveConfig>()
            .expect_err("broken secret")
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn load_returns_live_secrets_that_never_change() {
    let volume = Volume::mount(&[(API_KEY, "key-1")]);
    let config = loader(volume.path())
        .load::<LiveConfig>()
        .expect("valid config");
    let key = config.product.api_key.expect("api key");
    volume.update(&[(API_KEY, "key-2")]);
    assert_eq!(key.reread(), PollOutcome::Unchanged);
    assert_eq!(key.current().expose(), "key-1");
}

#[test]
fn a_group_refuses_secrets_of_separate_loads() {
    let volume = Volume::mount(&[(API_KEY, "key-1")]);
    let [first, second] = [(), ()].map(|()| load(volume.path()).0.api_key.expect("api key"));
    let fixed = LiveSecret::fixed(Secret::new("app".to_owned()));
    assert!(LiveSecretGroup::new([fixed, first.clone()]).is_ok());
    assert_eq!(
        LiveSecretGroup::new([first, second]).err(),
        Some(SecretGroupError)
    );
}

#[test]
fn formatting_never_reveals_a_live_secret() {
    let volume = Volume::mount(&[(API_KEY, "key-hunter2"), (PLAIN, "hunter2")]);
    let (config, reloader) = load(volume.path());
    let key = config.api_key.clone().expect("api key");
    let group = LiveSecretGroup::new([key.clone()]).expect("one source");
    let rendered = format!(
        "{config:?} {reloader:?} {key:?} {:?} {group:?} {:?}",
        key.current(),
        group.current()
    );
    assert!(rendered.contains("[redacted]"));
    assert!(!rendered.contains("hunter2"), "{rendered}");
}

#[test]
fn database_credentials_reload_and_a_url_with_a_login_is_rejected() {
    const URL: &str = "LIVE_APP__DATABASE__URL";
    const METHOD: &str = "LIVE_APP__DATABASE__CREDENTIALS__METHOD";
    const CERT: &str = "LIVE_APP__DATABASE__CREDENTIALS__CERT";
    const KEY: &str = "LIVE_APP__DATABASE__CREDENTIALS__KEY";
    const USER: &str = "LIVE_APP__DATABASE__CREDENTIALS__USERNAME";
    let files = |url, cert, key| {
        [
            (URL, url),
            (METHOD, "client_certificate"),
            (USER, "app"),
            (CERT, cert),
            (KEY, key),
        ]
    };
    let volume = Volume::mount(&files("postgres://db/app", "cert-1", "key-1"));
    let (config, reloader): (BaukitConfig<LiveConfig>, _) = loader(volume.path())
        .load_reloadable()
        .expect("valid config");
    assert_eq!(reloader.secret_names(), [CERT, KEY, USER, URL]);
    let DatabaseCredentials::ClientCertificate { cert, key, .. } =
        config.database.expect("database section").credentials
    else {
        panic!("the method file selects the certificate");
    };
    let pair = LiveSecretGroup::new([cert, key]).expect("one source");

    volume.update(&files("postgres://db/app", "cert-2", "key-2"));
    assert_eq!(reloader.poll(), changed(&[CERT, KEY]));
    assert_eq!(pair.current().expose(), ["cert-2", "key-2"]);

    volume.update(&files("postgres://app:pw@db/app", "cert-3", "key-3"));
    assert_eq!(
        reloader.poll(),
        PollOutcome::Rejected(RejectReason::Validation {
            paths: vec!["database.url".to_owned()]
        })
    );
    assert_eq!(pair.current().expose(), ["cert-2", "key-2"]);
}
