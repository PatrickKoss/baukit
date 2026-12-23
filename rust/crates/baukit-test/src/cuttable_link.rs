use std::{io, sync::Arc, time::Duration};

use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::Notify,
    time::sleep,
};

/// A TCP link to a PostgreSQL server that can lose its connections without closing them.
///
/// It stands for a network that drops packets, such as after a node failure or a changed network
/// policy. A client then gets no error and waits.
#[derive(Clone, Debug)]
pub struct CuttableLink {
    url: String,
    cut: Arc<Notify>,
}

impl CuttableLink {
    /// Opens a link to the server of `database_url` on a free local port.
    ///
    /// # Errors
    ///
    /// Any error of the local listener.
    ///
    /// # Panics
    ///
    /// When `database_url` is no PostgreSQL URL that names its host and port.
    pub async fn open(database_url: &str) -> io::Result<Self> {
        let options: PgConnectOptions = database_url.parse().expect("a PostgreSQL URL");
        let database = format!("{}:{}", options.get_host(), options.get_port());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = database_url.replace(&database, &listener.local_addr()?.to_string());
        assert_ne!(url, database_url, "the URL names its host and port");
        let cut = Arc::new(Notify::new());
        tokio::spawn(forward(listener, database, Arc::clone(&cut)));
        Ok(Self { url, cut })
    }

    /// The database URL through the link.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Connects a pool with one place, which the next caller gets only when the last one gave it back.
    ///
    /// It hands an idle connection out without a ping, so the first statement after [`Self::cut`] is
    /// the one that gets no answer.
    ///
    /// # Errors
    ///
    /// Any error of the first connection.
    pub async fn pool_of_one(&self) -> Result<PgPool, sqlx::Error> {
        PgPoolOptions::new()
            .max_connections(1)
            .test_before_acquire(false)
            .connect(&self.url)
            .await
    }

    /// Swallows everything on the connections that are open now, also their end. Connections opened
    /// later work.
    pub fn cut(&self) {
        self.cut.notify_waiters();
    }

    /// [`Self::cut`] once every connection of `pool` is idle.
    ///
    /// sqlx pings a connection before it takes it back. A cut during that ping keeps the place in the
    /// pool, whatever limit the statement before it had.
    pub async fn cut_idle(&self, pool: &PgPool) {
        while pool.num_idle() < pool.size() as usize {
            sleep(Duration::from_millis(1)).await;
        }
        self.cut();
    }
}

async fn forward(listener: TcpListener, database: String, cut: Arc<Notify>) {
    while let Ok((mut client, _)) = listener.accept().await {
        let (database, cut) = (database.clone(), Arc::clone(&cut));
        tokio::spawn(async move {
            let mut server = TcpStream::connect(database).await?;
            tokio::select! {
                copied = copy_bidirectional(&mut client, &mut server) => copied.map(drop),
                () = cut.notified() => std::future::pending().await,
            }
        });
    }
}
