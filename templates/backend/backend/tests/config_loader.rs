use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs::File,
    io::{Read, Seek, SeekFrom},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use baukit_config::{
    CHECK_CONFIG_FLAG, Environment,
    test_support::{EnvironmentKeys, effective_config},
};

use {{ context.app_crate }}_bin::{ProductConfig, config_loader};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const CHILD_MODE: &str = "BAUKIT_CONFIG_LOADER_TEST_MODE";
const COVERAGE_PROFILE_FILE: &str = "LLVM_PROFILE_FILE";
const ENV_PREFIX: &str = "{{ context.app_env }}";
const ORIGINS: &str = r#"["https://app.example.com", "http://127.0.0.1:5173"]"#;
const COMMANDS: &[&str] = &[
    env!("CARGO_BIN_EXE_api"),
    env!("CARGO_BIN_EXE_migrate"),
    env!("CARGO_BIN_EXE_{% if context.worker %}worker{% else %}purge{% endif %}"),
];
{% if context.auth_enabled %}const REDIRECT_URIS: &str = r#"["https://app.example.com/", "https://app.example.com/callback"]"#;
{% endif %}{% if context.mcp %}const HOSTS: &str = r#"["mcp.example.com", "localhost:8080"]"#;
const OAUTH_CLIENTS: &str = r#"["client_mcp", "client_assistant"]"#;
{% endif %}
#[test]
fn parses_json_array_environment_values() -> Result<(), Box<dyn Error>> {
    if let Ok(mode) = std::env::var(CHILD_MODE) {
        let config = config_loader(Environment::Staging)?
            .without_local_file()
            .without_dotenv()
            .load::<ProductConfig>()?;
        let origins = if mode == "empty" {
            Vec::new()
        } else {
            vec!["https://app.example.com", "http://127.0.0.1:5173"]
        };
        assert_eq!(config.http.cors_allowed_origins, origins);
{% if context.platform %}        let features = if mode == "empty" {
            Vec::new()
        } else {
            vec!["export", "offline"]
        };
        assert_eq!(
            config.product.platform.standalone_default.features,
            features
        );
{% endif %}{% if context.auth_enabled %}        assert_eq!(config.product.auth.authorized_parties, origins);
        assert_eq!(config.product.auth.first_party_clients, origins);
        if mode != "empty" {
            assert_eq!(
                config.product.auth.browser_session.redirect_uris,
                vec![
                    "https://app.example.com/",
                    "https://app.example.com/callback"
                ]
            );
        }
{% endif %}{% if context.mcp %}        assert_eq!(config.product.mcp.allowed_origins, origins);
        let hosts = if mode == "empty" {
            Vec::new()
        } else {
            vec!["mcp.example.com", "localhost:8080"]
        };
        assert_eq!(config.product.mcp.allowed_hosts, hosts);
        let clients = if mode == "empty" {
            Vec::new()
        } else {
            vec!["client_mcp", "client_assistant"]
        };
        assert_eq!(config.product.mcp.oauth_client_ids, clients);
{% endif %}        return Ok(());
    }

    for mode in ["empty", "populated"] {
        let output = configured_command(std::env::current_exe()?, mode)
            .args([
                "--exact",
                "config_loader::parses_json_array_environment_values",
                "--nocapture",
            ])
            .run_bounded()?;
        assert!(
            output.status.success(),
            "configuration subprocess failed: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
    Ok(())
}

/// Fails when a bump or a code change moves a default. To accept the new text, run the test with
/// `INSTA_UPDATE=always` and read the diff of the snapshots.
#[test]
fn effective_configuration() -> Result<(), Box<dyn Error>> {
    let config = effective_config::<ProductConfig>(config_loader)?;
    insta::assert_snapshot!("effective_settings", config.settings);
    insta::assert_snapshot!("effective_changes", config.changes);
    Ok(())
}

#[test]
fn every_setting_loads_from_its_environment_variable() -> Result<(), Box<dyn Error>> {
    EnvironmentKeys::new(config_loader(Environment::Local)?).check::<ProductConfig>()?;
    Ok(())
}

/// The gate runs the same flag with the environment of each overlay.
#[test]
fn every_command_checks_the_configuration_of_a_deployment() -> Result<(), Box<dyn Error>> {
    const DATABASE: (&str, &str) = ("DATABASE__URL", "postgres://postgres.example/app");
    const REDIS: (&str, &str) = ("RATE_LIMIT__REDIS_URL", "redis://redis.example");
    const MISSPELLED: (&str, &str) = ("DATABASE__MAX_CONECTIONS", "value-to-hide");

    let directory = tempfile::tempdir()?;
    let check = |executable: &str, variables: &[(&str, &str)]| {
        let mut command = configured_command(executable, "populated");
        command
            .current_dir(directory.path())
            .arg(CHECK_CONFIG_FLAG)
            .env(format!("{ENV_PREFIX}_ENVIRONMENT"), "production"){% if context.auth_enabled %}
            .env(
                format!("{ENV_PREFIX}__AUTH__MANAGE_URL"),
                "https://app.example/settings/permissions",
            ){% endif %};
        for (name, value) in variables {
            command.env(format!("{ENV_PREFIX}__{name}"), value);
        }
        command.run_bounded()
    };
    for executable in COMMANDS {
        let output = check(executable, &[DATABASE, REDIS])?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{executable}: {stderr}");

        let output = check(executable, &[DATABASE, REDIS, MISSPELLED])?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{executable}");
        assert!(stderr.contains("DATABASE__MAX_CONECTIONS"), "{stderr}");
        assert!(!stderr.contains("value-to-hide"), "{stderr}");

        let output = check(executable, &[REDIS])?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{executable}");
        assert!(stderr.contains("database.url: must be set"), "{stderr}");
    }
    Ok(())
}

{% if context.auth_enabled %}#[test]
fn a_deployed_api_needs_the_address_of_the_permissions_page() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    for (address, problem) in [
        (None, "is required outside the local environment"),
        (Some("app://settings/permissions"), "auth.manage_url"),
    ] {
        let mut command = configured_command(env!("CARGO_BIN_EXE_api"), "populated");
        command
            .current_dir(directory.path())
            .arg(CHECK_CONFIG_FLAG)
            .env(format!("{ENV_PREFIX}_ENVIRONMENT"), "production")
            .env(
                format!("{ENV_PREFIX}__DATABASE__URL"),
                "postgres://postgres.example/app",
            )
            .env(
                format!("{ENV_PREFIX}__RATE_LIMIT__REDIS_URL"),
                "redis://redis.example",
            );
        if let Some(address) = address {
            command.env(format!("{ENV_PREFIX}__AUTH__MANAGE_URL"), address);
        }
        let output = command.run_bounded()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{address:?}");
        assert!(stderr.contains(problem), "{stderr}");
    }
    Ok(())
}

{% endif %}{% if context.mcp %}/// The key held one client before it became a list. Ignored, it would open the endpoint to every
/// client that carries `mcp.required_scopes`.
#[test]
fn the_former_oauth_client_id_stops_every_command() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    for executable in COMMANDS {
        let output = configured_command(executable, "populated")
            .current_dir(directory.path())
            .env(format!("{ENV_PREFIX}_ENVIRONMENT"), "local")
            .env(
                format!("{ENV_PREFIX}__MCP__REQUIRED_SCOPES"),
                r#"["items:read"]"#,
            )
            .env(format!("{ENV_PREFIX}__MCP__OAUTH_CLIENT_ID"), "client_mcp")
            .run_bounded()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{executable}");
        assert!(stderr.contains("`oauth_client_id`"), "{stderr}");
        assert!(!stderr.contains("client_mcp"), "{stderr}");
    }

    let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
    std::fs::write(
        file.path(),
        "[mcp]\noauth_client_id = \"client_mcp\"\nrequired_scopes = [\"items:read\"]\n",
    )?;
    let error = config_loader(Environment::Local)?
        .local_file(file.path())
        .without_dotenv()
        .load::<ProductConfig>()
        .expect_err("the former key was accepted");
    assert!(error.to_string().contains("`oauth_client_id`"), "{error}");
    Ok(())
}

#[test]
fn shared_mcp_environment_reaches_database_setup_in_every_command() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    for executable in COMMANDS {
        let output = configured_command(executable, "populated")
            .current_dir(directory.path())
            .env(format!("{ENV_PREFIX}_ENVIRONMENT"), "local")
            .env(
                format!("{ENV_PREFIX}__DATABASE__URL"),
                "postgres://127.0.0.1/config-test?sslmode=invalid",
            )
            .run_bounded()?;
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("for `ssl_mode`"),
            "command did not reach database setup: {}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
    Ok(())
}

{% endif %}pub struct CommandOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub trait RunBounded {
    fn run_bounded(&mut self) -> Result<CommandOutput, Box<dyn Error>>;
}

impl RunBounded for Command {
    fn run_bounded(&mut self) -> Result<CommandOutput, Box<dyn Error>> {
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = self
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let pid = child.id();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || sender.send(child.wait()));
        let status = match receiver.recv_timeout(COMMAND_TIMEOUT) {
            Ok(status) => status?,
            Err(_) => {
                let state = process_state(pid);
                Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status()?;
                receiver.recv()??;
                return Err(format!(
                    "{self:?} ran longer than {COMMAND_TIMEOUT:?}; child state: {state}"
                )
                .into());
            }
        };
        Ok(CommandOutput {
            status,
            stdout: read_all(&mut stdout)?,
            stderr: read_all(&mut stderr)?,
        })
    }
}

fn process_state(pid: u32) -> String {
    let read = |name: &str| std::fs::read_to_string(format!("/proc/{pid}/{name}")).ok();
    let status = read("status").unwrap_or_default();
    let state = status.lines().find(|line| line.starts_with("State:"));
    format!(
        "{} wchan={}",
        state.unwrap_or("unknown"),
        read("wchan").unwrap_or_default()
    )
}

fn read_all(file: &mut File) -> Result<Vec<u8>, Box<dyn Error>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn keep_coverage_profile(command: &mut Command, profile_file: Option<OsString>) {
    if let Some(profile_file) = profile_file {
        command.env(COVERAGE_PROFILE_FILE, profile_file);
    }
}

#[test]
fn configured_command_keeps_the_coverage_profile_path() {
    let mut command = Command::new("child");
    command.env_clear();
    keep_coverage_profile(&mut command, Some(OsString::from("cov-%p.profraw")));
    let profile = command
        .get_envs()
        .find(|(key, _)| *key == COVERAGE_PROFILE_FILE)
        .and_then(|(_, value)| value);
    assert_eq!(profile, Some(OsStr::new("cov-%p.profraw")));
}

pub fn configured_command(executable: impl AsRef<OsStr>, mode: &str) -> Command {
    let mut command = Command::new(executable);
    let origins = if mode == "empty" { "[]" } else { ORIGINS };
    command.env_clear();
    keep_coverage_profile(&mut command, std::env::var_os(COVERAGE_PROFILE_FILE));
    command
        .env(CHILD_MODE, mode)
        .env(format!("{ENV_PREFIX}__HTTP__CORS_ALLOWED_ORIGINS"), origins);
{% if context.auth_enabled %}    command
        .env(
            format!("{ENV_PREFIX}__AUTH__ISSUER"),
            "https://identity.example.com",
        )
        .env(format!("{ENV_PREFIX}__AUTH__CLIENT_ID"), "config-test")
        .env(format!("{ENV_PREFIX}__AUTH__AUTHORIZED_PARTIES"), origins)
        .env(format!("{ENV_PREFIX}__AUTH__FIRST_PARTY_CLIENTS"), origins);
    if mode != "empty" {
        command.env(
            format!("{ENV_PREFIX}__AUTH__BROWSER_SESSION__REDIRECT_URIS"),
            REDIRECT_URIS,
        );
    }
{% endif %}{% if context.mcp %}    let (hosts, clients) = if mode == "empty" {
        ("[]", "[]")
    } else {
        (HOSTS, OAUTH_CLIENTS)
    };
    command
        .env(format!("{ENV_PREFIX}__MCP__ALLOWED_HOSTS"), hosts)
        .env(format!("{ENV_PREFIX}__MCP__OAUTH_CLIENT_IDS"), clients)
        .env(format!("{ENV_PREFIX}__MCP__ALLOWED_ORIGINS"), origins);
{% endif %}{% if context.platform %}    command.env(
        format!("{ENV_PREFIX}__PLATFORM__STANDALONE_DEFAULT__FEATURES"),
        if mode == "empty" {
            "[]"
        } else {
            r#"["export","offline"]"#
        },
    );
{% endif %}    command
}
