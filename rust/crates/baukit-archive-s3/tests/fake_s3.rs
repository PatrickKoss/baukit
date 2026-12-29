//! A TCP listener that answers each connection with prepared bytes and keeps the requests.

use std::sync::{Arc, Mutex};

use baukit_archive_s3::{S3ArchiveConfig, S3ArchiveStore, S3Credentials};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use url::Url;

pub const SECRET: &str = "archive-secret-key";

pub struct FakeS3 {
    pub store: S3ArchiveStore,
    requests: Arc<Mutex<Vec<String>>>,
}

impl FakeS3 {
    pub async fn answering(answer: impl Into<Vec<u8>>) -> Self {
        let answer = answer.into();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let request = read_request(&mut stream).await;
                seen.lock().expect("requests").push(request);
                stream.write_all(&answer).await.expect("answer");
                stream.shutdown().await.expect("shutdown");
            }
        });
        let endpoint = format!("http://{address}");
        Self {
            store: S3ArchiveStore::new(&config(&endpoint)).expect("store"),
            requests,
        }
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

pub fn config(endpoint: &str) -> S3ArchiveConfig {
    S3ArchiveConfig {
        endpoint: Url::parse(endpoint).expect("endpoint"),
        region: "us-east-1".to_owned(),
        bucket: "audit".to_owned(),
        credentials: S3Credentials::new("archive-access-key", SECRET),
    }
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut received = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let count = stream.read(&mut chunk).await.expect("request");
        received.extend_from_slice(&chunk[..count]);
        let text = String::from_utf8_lossy(&received).into_owned();
        if count == 0 || is_complete(&text) {
            return text;
        }
    }
}

fn is_complete(request: &str) -> bool {
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.parse().expect("length"));
    body.len() >= length
}
