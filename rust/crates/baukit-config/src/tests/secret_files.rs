use super::*;

const URL: &str = "postgres://files:p%40ss@db.internal:5432/app";

fn load() -> Result<BaukitConfig<ProductConfig>, LoadError> {
    ConfigLoader::new("files-app", Environment::Local)?
        .without_local_file()
        .without_dotenv()
        .load()
}

fn run_with_directory(test_name: &str, directory: &Path, extra: &[(&str, &str)]) {
    let directory = directory.to_str().expect("UTF-8 path");
    let mut environment = vec![("FILES_APP_SECRETS_DIR", directory)];
    environment.extend_from_slice(extra);
    run_env_helper(&format!("secret_files::{test_name}"), &environment);
}

fn is_helper() -> bool {
    std::env::var_os("BAUKIT_CONFIG_ENV_HELPER").is_some()
}

#[test]
fn mounted_files_set_the_fields_their_names_spell() {
    let directory = TestDirectory::new();
    let files = directory.path();
    // Kubernetes mounts a Secret as symlinks into a hidden, timestamped directory.
    let data = files.join("..data");
    fs::create_dir(&data).expect("create data directory");
    fs::write(data.join("url"), URL).expect("write database URL");
    std::os::unix::fs::symlink("..data/url", files.join("FILES_APP__DATABASE__URL"))
        .expect("link database URL");
    for (name, value) in [
        ("FILES_APP__LEADING_ZERO_SECRET", "00123"),
        ("FILES_APP__JSON_ARRAY_SECRET", "[\"literal\"]"),
        (
            "FILES_APP__HTTP__CORS_ALLOWED_ORIGINS",
            "[\"https://app.example.com\"]",
        ),
        ("FILES_APP__FEATURE_LIMIT", "3"),
        ("OTHER_APP__FEATURE_LIMIT", "99"),
    ] {
        fs::write(files.join(name), value).expect("write secret file");
    }
    fs::write(files.join("keystore.p12"), [0xff, 0xfe]).expect("write binary file");

    run_with_directory("files_helper", files, &[("FILES_APP__FEATURE_LIMIT", "8")]);
}

#[test]
fn files_helper() {
    if !is_helper() {
        return;
    }
    let config = load().expect("valid config from files");
    assert_eq!(
        config
            .database
            .expect("database section")
            .url
            .current()
            .expose(),
        URL
    );
    let secret =
        |value: &Option<Secret<String>>| value.as_ref().map(|value| value.expose().clone());
    assert_eq!(
        secret(&config.product.leading_zero_secret).as_deref(),
        Some("00123")
    );
    assert_eq!(
        secret(&config.product.json_array_secret).as_deref(),
        Some("[\"literal\"]")
    );
    assert_eq!(
        config.http.cors_allowed_origins,
        ["https://app.example.com"]
    );
    assert_eq!(
        config.product.feature_limit, 8,
        "a variable wins over a file"
    );
}

#[test]
fn files_win_over_the_local_file() {
    let directory = TestDirectory::new();
    fs::write(directory.path().join("FILES_APP__FEATURE_LIMIT"), "3").expect("write secret file");
    fs::write(directory.path().join("local.toml"), "feature_limit = 7").expect("write local file");
    run_with_directory("local_file_helper", directory.path(), &[]);
}

#[test]
fn local_file_helper() {
    if !is_helper() {
        return;
    }
    let directory = std::env::var("FILES_APP_SECRETS_DIR").expect("secrets directory");
    let config = ConfigLoader::new("files-app", Environment::Local)
        .expect("valid loader")
        .local_file(Path::new(&directory).join("local.toml"))
        .without_dotenv()
        .load::<ProductConfig>()
        .expect("valid config");
    assert_eq!(config.product.feature_limit, 3);
}

#[test]
fn a_missing_directory_fails_the_load() {
    let directory = TestDirectory::new();
    run_with_directory(
        "missing_directory_helper",
        &directory.path().join("absent"),
        &[],
    );
}

#[test]
fn missing_directory_helper() {
    if !is_helper() {
        return;
    }
    let error = load().expect_err("missing directory").to_string();
    assert!(error.contains("FILES_APP_SECRETS_DIR"), "{error}");
    assert!(error.contains("absent"), "{error}");
}

#[test]
fn a_file_that_is_not_text_fails_without_its_contents() {
    let directory = TestDirectory::new();
    let file = directory.path().join("FILES_APP__LEADING_ZERO_SECRET");
    fs::write(file, b"hunter2\xff").expect("write secret file");
    run_with_directory("not_text_helper", directory.path(), &[]);
}

#[test]
fn not_text_helper() {
    if !is_helper() {
        return;
    }
    let error = format!("{:?}", load().expect_err("not UTF-8"));
    assert!(error.contains("FILES_APP__LEADING_ZERO_SECRET"), "{error}");
    assert!(!error.contains("hunter2"), "{error}");
}

#[test]
fn an_empty_variable_reads_no_files() {
    run_with_directory("empty_variable_helper", Path::new(""), &[]);
}

#[test]
fn empty_variable_helper() {
    if is_helper() {
        assert_eq!(load().expect("defaults").product.feature_limit, 0);
    }
}
