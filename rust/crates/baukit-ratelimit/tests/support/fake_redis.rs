use std::{
    io,
    sync::{Arc, Mutex, MutexGuard},
};

use rustls::pki_types::CertificateDer;
use tokio::{
    io::{
        AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _,
        BufReader,
    },
    net::{TcpListener, TcpStream},
    task::AbortHandle,
};
use tokio_rustls::TlsAcceptor;

use super::MASTER_NAME;

/// Speaks enough RESP for the store and lets a test decide when logins and connections fail.
#[derive(Clone)]
pub(crate) struct FakeRedis {
    port: u16,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    passwords: Vec<String>,
    tls: Option<TlsAcceptor>,
    sentinel_for: Option<u16>,
    refused_handshakes: usize,
    stall_logins: bool,
    close_on_next_eval: bool,
    logins: Vec<Login>,
    evals: usize,
    connections: Vec<AbortHandle>,
}

#[derive(Clone)]
pub(crate) struct Login {
    pub(crate) password: Option<String>,
    pub(crate) client_certificate: Option<CertificateDer<'static>>,
    pub(crate) accepted: bool,
}

enum Reply {
    Text(String),
    Never,
    Close,
}

impl FakeRedis {
    pub(crate) async fn start(passwords: &[&str]) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        Self::serve(listener, passwords)
    }

    pub(crate) async fn start_tls(tls: TlsAcceptor) -> io::Result<Self> {
        let redis = Self::start(&[]).await?;
        redis.set_tls(tls);
        Ok(redis)
    }

    pub(crate) async fn start_sentinel(master: &Self) -> io::Result<Self> {
        let sentinel = Self::start(&[]).await?;
        sentinel.set_master(master);
        Ok(sentinel)
    }

    pub(crate) fn serve(listener: TcpListener, passwords: &[&str]) -> io::Result<Self> {
        let redis = Self {
            port: listener.local_addr()?.port(),
            state: Arc::default(),
        };
        redis.set_passwords(passwords);
        let server = redis.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let connection = server.clone();
                let task = tokio::spawn(async move {
                    let _ = connection.accept(stream).await;
                });
                server.state().connections.push(task.abort_handle());
            }
        });
        Ok(redis)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("fake Redis state")
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn set_passwords(&self, passwords: &[&str]) {
        self.state().passwords = passwords
            .iter()
            .map(|&password| password.to_owned())
            .collect();
    }

    pub(crate) fn set_tls(&self, tls: TlsAcceptor) {
        self.state().tls = Some(tls);
    }

    pub(crate) fn set_master(&self, master: &Self) {
        self.state().sentinel_for = Some(master.port);
    }

    pub(crate) fn stall_logins(&self, stall: bool) {
        self.state().stall_logins = stall;
    }

    pub(crate) fn close_on_next_eval(&self) {
        self.state().close_on_next_eval = true;
    }

    pub(crate) fn close_connections(&self) {
        for connection in self.state().connections.drain(..) {
            connection.abort();
        }
    }

    pub(crate) fn open_connections(&self) -> usize {
        let mut state = self.state();
        state
            .connections
            .retain(|connection| !connection.is_finished());
        state.connections.len()
    }

    pub(crate) fn refused_handshakes(&self) -> usize {
        self.state().refused_handshakes
    }

    pub(crate) fn logins(&self) -> Vec<Login> {
        self.state().logins.clone()
    }

    pub(crate) fn evals(&self) -> usize {
        self.state().evals
    }

    pub(crate) fn accepted(&self, password: &str) -> bool {
        self.logins()
            .iter()
            .any(|login| login.accepted && login.password.as_deref() == Some(password))
    }

    async fn accept(&self, stream: TcpStream) -> io::Result<()> {
        let tls = self.state().tls.clone();
        let Some(tls) = tls else {
            return self.converse(stream, None).await;
        };
        let stream = tls
            .accept(stream)
            .await
            .inspect_err(|_| self.state().refused_handshakes += 1)?;
        let certificate = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first())
            .map(|leaf| leaf.clone().into_owned());
        self.converse(stream, certificate).await
    }

    async fn converse(
        &self,
        stream: impl AsyncRead + AsyncWrite + Unpin,
        certificate: Option<CertificateDer<'static>>,
    ) -> io::Result<()> {
        let mut stream = BufReader::new(stream);
        loop {
            let command = read_command(&mut stream).await?;
            match self.reply(&command, certificate.as_ref()) {
                Reply::Text(reply) => {
                    stream.write_all(reply.as_bytes()).await?;
                    stream.flush().await?;
                }
                Reply::Never => {}
                Reply::Close => return Ok(()),
            }
        }
    }

    fn reply(&self, command: &[String], certificate: Option<&CertificateDer<'static>>) -> Reply {
        let mut state = self.state();
        let reply = match command[0].as_str() {
            "HELLO" => return state.login(command, certificate),
            "EVAL" => {
                state.evals += 1;
                if std::mem::take(&mut state.close_on_next_eval) {
                    return Reply::Close;
                }
                "*3\r\n:1\r\n:5\r\n:0\r\n".to_owned()
            }
            "ROLE" if state.sentinel_for.is_some() => {
                format!("*2\r\n$8\r\nsentinel\r\n*1\r\n{}", bulk(MASTER_NAME))
            }
            "ROLE" => "*3\r\n$6\r\nmaster\r\n:0\r\n*0\r\n".to_owned(),
            "SENTINEL" => {
                let port = state.sentinel_for.expect("a Sentinel").to_string();
                let fields = [
                    "name",
                    MASTER_NAME,
                    "ip",
                    "127.0.0.1",
                    "port",
                    &port,
                    "flags",
                    "master",
                ];
                format!("*1\r\n*{}\r\n{}", fields.len(), fields.map(bulk).concat())
            }
            _ => "+OK\r\n".to_owned(),
        };
        Reply::Text(reply)
    }
}

impl State {
    fn login(
        &mut self,
        command: &[String],
        certificate: Option<&CertificateDer<'static>>,
    ) -> Reply {
        let password = command
            .iter()
            .position(|argument| argument == "AUTH")
            .map(|auth| command[auth + 2].clone());
        let accepted = password
            .as_ref()
            .is_none_or(|password| self.passwords.contains(password));
        self.logins.push(Login {
            password,
            client_certificate: certificate.cloned(),
            accepted,
        });
        if self.stall_logins {
            return Reply::Never;
        }
        Reply::Text(if accepted {
            "%1\r\n$5\r\nproto\r\n:3\r\n".to_owned()
        } else {
            "-WRONGPASS invalid username-password pair\r\n".to_owned()
        })
    }
}

fn bulk(text: &str) -> String {
    format!("${}\r\n{text}\r\n", text.len())
}

async fn read_command(
    stream: &mut BufReader<impl AsyncRead + AsyncWrite + Unpin>,
) -> io::Result<Vec<String>> {
    let count = read_length(stream).await?;
    let mut command = Vec::with_capacity(count);
    for _ in 0..count {
        let length = read_length(stream).await?;
        let mut argument = vec![0; length + 2];
        stream.read_exact(&mut argument).await?;
        argument.truncate(length);
        command.push(String::from_utf8(argument).map_err(io::Error::other)?);
    }
    Ok(command)
}

async fn read_length(
    stream: &mut BufReader<impl AsyncRead + AsyncWrite + Unpin>,
) -> io::Result<usize> {
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.trim_end()
        .get(1..)
        .unwrap_or_default()
        .parse()
        .map_err(io::Error::other)
}
