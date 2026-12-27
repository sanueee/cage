//! Minimal SOCKS5 client (RFC 1928, RFC 1929), CONNECT only.
//!
//! Domain names are always sent to the proxy unresolved (`ATYP=0x03`), so the
//! host's DNS resolver never learns which sites the sandbox visits.

use std::{io, time::Duration};

use cage_core::{Host, ProxyEndpoint, Target};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

#[derive(Debug, thiserror::Error)]
pub enum SocksError {
    #[error("proxy did not answer within {} s", .0.as_secs_f32())]
    Timeout(Duration),
    #[error("no connection to the proxy: {0}")]
    Connect(#[source] io::Error),
    #[error("proxy dropped the connection: {0}")]
    Io(#[from] io::Error),
    #[error("the server does not look like SOCKS5")]
    NotSocks5,
    #[error("proxy requires a username and password")]
    AuthRequired,
    #[error("proxy did not accept the username or password")]
    AuthRejected,
    #[error("proxy refused: {}", reply_text(*.0))]
    Refused(u8),
}

pub fn reply_text(code: u8) -> &'static str {
    match code {
        0x01 => "internal server error",
        0x02 => "not allowed by the proxy rules",
        0x03 => "network unreachable",
        0x04 => "host unreachable or name not found",
        0x05 => "connection refused by the target server",
        0x06 => "TTL expired",
        0x07 => "command not supported",
        0x08 => "address type not supported",
        _ => "unknown reply code",
    }
}

/// Opens a tunnel to `target` through `proxy`. `limit` covers the whole
/// handshake, including the TCP connection to the proxy.
pub async fn connect(proxy: &ProxyEndpoint, target: &Target, limit: Duration) -> Result<TcpStream, SocksError> {
    timeout(limit, handshake(proxy, target)).await.map_err(|_| SocksError::Timeout(limit))?
}

async fn handshake(proxy: &ProxyEndpoint, target: &Target) -> Result<TcpStream, SocksError> {
    let port = proxy.addr.port;
    let tcp = match &proxy.addr.host {
        Host::Domain(name) => TcpStream::connect((name.as_str(), port)).await,
        Host::V4(ip) => TcpStream::connect((*ip, port)).await,
        Host::V6(ip) => TcpStream::connect((*ip, port)).await,
    };
    let mut s = tcp.map_err(SocksError::Connect)?;
    crate::tune(&s);

    const NO_AUTH: u8 = 0x00;
    const USER_PASS: u8 = 0x02;
    match &proxy.auth {
        Some(_) => s.write_all(&[5, 2, NO_AUTH, USER_PASS]).await?,
        None => s.write_all(&[5, 1, NO_AUTH]).await?,
    }
    let mut reply = [0u8; 2];
    s.read_exact(&mut reply).await?;
    match (reply, &proxy.auth) {
        ([5, NO_AUTH], _) => {}
        ([5, USER_PASS], Some(auth)) => {
            // Lengths were limited to 255 when the endpoint was parsed.
            let (user, pass) = (auth.user.expose().as_bytes(), auth.pass.expose().as_bytes());
            let mut msg = vec![1, user.len() as u8];
            msg.extend(user);
            msg.push(pass.len() as u8);
            msg.extend(pass);
            s.write_all(&msg).await?;
            s.read_exact(&mut reply).await?;
            if reply[1] != 0 {
                return Err(SocksError::AuthRejected);
            }
        }
        ([5, _], Some(_)) => return Err(SocksError::AuthRejected),
        ([5, _], None) => return Err(SocksError::AuthRequired),
        _ => return Err(SocksError::NotSocks5),
    }

    let mut msg = vec![5, 1, 0];
    match &target.host {
        Host::Domain(name) => {
            // `Host::parse` caps names at 253 bytes.
            msg.extend([3, name.len() as u8]);
            msg.extend(name.as_bytes());
        }
        Host::V4(ip) => {
            msg.push(1);
            msg.extend(ip.octets());
        }
        Host::V6(ip) => {
            msg.push(4);
            msg.extend(ip.octets());
        }
    }
    msg.extend(target.port.to_be_bytes());
    s.write_all(&msg).await?;

    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(SocksError::NotSocks5);
    }
    if head[1] != 0 {
        return Err(SocksError::Refused(head[1]));
    }
    let bound = match head[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(s.read_u8().await?),
        _ => return Err(SocksError::NotSocks5),
    };
    let mut skip = [0u8; 257];
    s.read_exact(&mut skip[..bound + 2]).await?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    const LIMIT: Duration = Duration::from_secs(2);

    /// Accepts one connection, answers with `replies` in turn and returns what
    /// the client sent before each reply.
    async fn server(replies: Vec<Vec<u8>>) -> (u16, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut got = Vec::new();
            for r in replies {
                let mut buf = vec![0; 1024];
                let n = s.read(&mut buf).await.unwrap();
                buf.truncate(n);
                got.push(buf);
                s.write_all(&r).await.unwrap();
            }
            got
        });
        (port, task)
    }

    fn target() -> Target {
        Target::parse("example.com:443", None).unwrap()
    }

    #[tokio::test]
    async fn sends_the_domain_unresolved() {
        let ok = vec![5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        let (port, task) = server(vec![vec![5, 2], vec![1, 0], [ok, b"hi".to_vec()].concat()]).await;
        let proxy = ProxyEndpoint::parse(&format!("127.0.0.1:{port}:bob:pw")).unwrap();
        let mut s = connect(&proxy, &target(), LIMIT).await.unwrap();
        let mut buf = [0; 2];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi", "bytes after the reply belong to the tunnel");
        let got = task.await.unwrap();
        assert_eq!(got[0], [5, 2, 0, 2]);
        assert_eq!(got[1], b"\x01\x03bob\x02pw");
        assert_eq!(got[2], b"\x05\x01\x00\x03\x0bexample.com\x01\xbb");
    }

    #[tokio::test]
    async fn explains_failures() {
        let run = async |replies: Vec<Vec<u8>>, creds: &str| {
            let (port, _task) = server(replies).await;
            let proxy = ProxyEndpoint::parse(&format!("127.0.0.1:{port}{creds}")).unwrap();
            connect(&proxy, &target(), LIMIT).await.unwrap_err()
        };
        assert!(matches!(run(vec![vec![5, 0xff]], "").await, SocksError::AuthRequired));
        assert!(matches!(run(vec![vec![5, 2], vec![1, 1]], ":u:p").await, SocksError::AuthRejected));
        assert!(matches!(run(vec![b"HT".to_vec()], "").await, SocksError::NotSocks5));
        assert!(matches!(run(vec![vec![5, 0], vec![5, 4, 0, 1]], "").await, SocksError::Refused(4)));
        assert!(matches!(run(vec![], "").await, SocksError::Io(_)));
    }

    #[tokio::test]
    async fn silent_server_times_out() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = ProxyEndpoint::parse(&l.local_addr().unwrap().to_string()).unwrap();
        let err = connect(&proxy, &target(), Duration::from_millis(50)).await.unwrap_err();
        assert!(matches!(err, SocksError::Timeout(_)));
    }
}
