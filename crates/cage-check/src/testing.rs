//! Loopback stand-ins for a SOCKS5 proxy and the web server behind it.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use cage_core::ProxyEndpoint;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
};

pub const USER: &str = "bob";
pub const PASS: &str = "hunter2";

/// Sends the same bytes to every client and remembers the request heads.
pub struct Origin {
    pub addr: SocketAddr,
    pub requests: Arc<Mutex<Vec<String>>>,
}

pub async fn origin(answer: impl Into<Vec<u8>>) -> Origin {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (seen, answer) = (requests.clone(), Arc::new(answer.into()));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (seen, answer) = (seen.clone(), answer.clone());
            tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(s.read_u8().await?);
                }
                seen.lock().unwrap().push(String::from_utf8(head).unwrap());
                s.write_all(&answer).await?;
                s.shutdown().await
            });
        }
    });
    Origin { addr, requests }
}

/// Answers the first byte it gets and then keeps the connection open forever.
pub async fn stuck_origin(answer: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        s.read_u8().await.unwrap();
        s.write_all(answer.as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    });
    addr
}

pub fn answer(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

/// Accepts [`USER`] and [`PASS`] only. Every tunnel ends at `origin`, whatever
/// name was asked for, so a test passes only if the client leaves resolving to
/// the proxy. `delay` is added before the tunnel opens.
pub async fn proxy(origin: SocketAddr, delay: Duration) -> ProxyEndpoint {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = endpoint(&listener, PASS);
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(tunnel(s, origin, delay));
        }
    });
    endpoint
}

/// Accepts connections and never answers; works while the listener is alive.
pub async fn hanging_proxy() -> (ProxyEndpoint, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    (endpoint(&listener, PASS), listener)
}

fn endpoint(listener: &TcpListener, pass: &str) -> ProxyEndpoint {
    ProxyEndpoint::parse(&format!("{}:{USER}:{pass}", listener.local_addr().unwrap())).unwrap()
}

async fn tunnel(mut s: TcpStream, origin: SocketAddr, delay: Duration) -> std::io::Result<()> {
    let mut greeting = [0; 4];
    s.read_exact(&mut greeting).await?;
    s.write_all(&[5, 2]).await?;
    s.read_u8().await?;
    let mut login = Vec::new();
    for _ in 0..2 {
        let mut part = vec![0; s.read_u8().await?.into()];
        s.read_exact(&mut part).await?;
        login.push(part);
    }
    let known = login == [USER.as_bytes(), PASS.as_bytes()];
    s.write_all(&[1, u8::from(!known)]).await?;
    if !known {
        return Ok(());
    }
    let mut head = [0; 4];
    s.read_exact(&mut head).await?;
    let address = match head[3] {
        1 => 4,
        4 => 16,
        _ => s.read_u8().await?.into(),
    };
    s.read_exact(&mut vec![0; address + 2]).await?;
    tokio::time::sleep(delay).await;
    let mut upstream = TcpStream::connect(origin).await?;
    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    copy_bidirectional(&mut s, &mut upstream).await?;
    Ok(())
}
