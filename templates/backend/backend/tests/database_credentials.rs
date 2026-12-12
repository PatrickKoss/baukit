use std::{error::Error, io, net::Ipv4Addr, path::Path, time::Duration};

use baukit_config::{BaukitConfig, Environment, SecretReloader};
use baukit_runtime::{ShutdownToken, TaskSupervisor};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use {{ context.app_crate }}_bin::connect_database;
use {{ context.app_crate }}_bin::spawn_secret_reload;
use {{ context.app_crate }}_bin::{ProductConfig, config_loader};

const ENV_PREFIX: &str = "{{ context.app_env }}";
const OLD_PASSWORD: &str = "old:p@ss/?";
const NEW_PASSWORD: &str = "new:p@ss/?";
const STEP_LIMIT: Duration = Duration::from_secs(60);
const ASK_FOR_PASSWORD: &[u8] = b"R\0\0\0\x08\0\0\0\x03";
const LOGIN_ACCEPTED: &[u8] = b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I";

fn load(directory: &Path) -> Result<(BaukitConfig<ProductConfig>, SecretReloader), Box<dyn Error>> {
{% if context.auth_clerk %}    let issuer_file = "{{ context.app_env }}__AUTH__ISSUER";
    std::fs::write(directory.join(issuer_file), "https://identity.example.com")?;
{% elif context.auth_workos %}    let client_id_file = "{{ context.app_env }}__AUTH__CLIENT_ID";
    std::fs::write(directory.join(client_id_file), "config-test")?;
{% endif %}    Ok(config_loader(Environment::Local)?
        .without_local_file()
        .without_dotenv()
        .secrets_dir(directory)
        .load_reloadable::<ProductConfig>()?)
}

async fn read_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let length = stream.read_u32().await?;
    let body = usize::try_from(length).map_err(io::Error::other)?;
    let mut frame = vec![0; body.saturating_sub(size_of::<u32>())];
    stream.read_exact(&mut frame).await?;
    Ok(frame)
}

/// Accepts one PostgreSQL login, returns its password, and drops the session.
async fn accept_login(listener: &TcpListener) -> io::Result<String> {
    let (mut stream, _) = listener.accept().await?;
    let _startup = read_frame(&mut stream).await?;
    stream.write_all(ASK_FOR_PASSWORD).await?;
    let _message_type = stream.read_u8().await?;
    let password = read_frame(&mut stream).await?;
    stream.write_all(LOGIN_ACCEPTED).await?;
    Ok(String::from_utf8_lossy(&password)
        .trim_end_matches('\0')
        .to_owned())
}

async fn next_password(
    passwords: &mut mpsc::UnboundedReceiver<String>,
) -> Result<String, Box<dyn Error>> {
    let password = tokio::time::timeout(STEP_LIMIT, passwords.recv()).await?;
    password.ok_or_else(|| "the login server stopped".into())
}

#[tokio::test]
async fn a_rotated_database_password_works_without_a_restart() -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let (sender, mut passwords) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        while let Ok(password) = accept_login(&listener).await {
            if sender.send(password).is_err() {
                return;
            }
        }
    });

    let secrets_dir = tempfile::tempdir()?;
    let write = |key: &str, value: &str| {
        std::fs::write(
            secrets_dir.path().join(format!("{ENV_PREFIX}__{key}")),
            value,
        )
    };
    write(
        "DATABASE__URL",
        &format!("postgres://127.0.0.1:{port}/app?sslmode=disable"),
    )?;
    write("DATABASE__CREDENTIALS__METHOD", "password")?;
    write("DATABASE__CREDENTIALS__USERNAME", "app")?;
    write("DATABASE__CREDENTIALS__PASSWORD", OLD_PASSWORD)?;
    let (config, secrets) = load(secrets_dir.path())?;
    let database = config.database.ok_or("database section")?;

    let shutdown = ShutdownToken::new(STEP_LIMIT);
    let mut tasks = TaskSupervisor::new(shutdown.clone());
    spawn_secret_reload(&mut tasks, secrets, &shutdown);
    let pool = connect_database(&mut tasks, &database, STEP_LIMIT, &shutdown).await?;
    assert_eq!(next_password(&mut passwords).await?, OLD_PASSWORD);

    write("DATABASE__CREDENTIALS__PASSWORD", NEW_PASSWORD)?;
    let rotated = async {
        loop {
            let _dropped_session = pool.acquire().await;
            if next_password(&mut passwords).await? == NEW_PASSWORD {
                return Ok::<(), Box<dyn Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(STEP_LIMIT, rotated).await??;

    shutdown.trigger();
    tasks.join().await?;
    server.abort();
    Ok(())
}
