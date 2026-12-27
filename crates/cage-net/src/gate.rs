//! Authentication of connections coming from the gate container.
//!
//! The bridges listen on the host's loopback, where any local program could
//! connect. The gate (HAProxy) therefore opens every connection with a PROXY
//! protocol v2 header carrying the session token in the `PP2_TYPE_UNIQUE_ID`
//! field. The token is random per session, is known only to the host and the
//! gate, and never reaches the sandbox itself.

use std::{fmt, time::Duration};

use tokio::io::{AsyncRead, AsyncReadExt};

const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
const VERSION_2_PROXY: u8 = 0x21;
const TLV_UNIQUE_ID: u8 = 0x05;
const MAX_HEADER: usize = 1024;
const DEADLINE: Duration = Duration::from_secs(5);

/// 32 random hex characters.
#[derive(Clone)]
pub struct GateToken(String);

impl GateToken {
    pub fn random() -> Self {
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).expect("the OS random generator is available");
        Self(raw.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// The value to hand to the gate container through its environment.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn matches(&self, other: &[u8]) -> bool {
        // Compares every byte so that timing says nothing about the prefix.
        let own = self.0.as_bytes();
        own.len() == other.len() && own.iter().zip(other).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

impl fmt::Debug for GateToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GateToken(***)")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("the connection did not come from the gate container")]
    NotAGate,
    #[error("invalid session token")]
    BadToken,
    #[error("the gate did not send the header in time")]
    Timeout,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Consumes the PROXY v2 header and checks the token. On success the stream is
/// positioned at the first byte sent by the sandbox.
pub async fn authenticate<S: AsyncRead + Unpin>(stream: &mut S, token: &GateToken) -> Result<(), GateError> {
    tokio::time::timeout(DEADLINE, read_header(stream, token)).await.map_err(|_| GateError::Timeout)?
}

async fn read_header<S: AsyncRead + Unpin>(stream: &mut S, token: &GateToken) -> Result<(), GateError> {
    let mut fixed = [0u8; 16];
    stream.read_exact(&mut fixed).await?;
    if fixed[..12] != SIGNATURE || fixed[12] != VERSION_2_PROXY {
        return Err(GateError::NotAGate);
    }
    let addresses = match fixed[13] {
        0x11 => 12,
        0x21 => 36,
        _ => return Err(GateError::NotAGate),
    };
    let len = usize::from(u16::from_be_bytes([fixed[14], fixed[15]]));
    if len > MAX_HEADER || len < addresses {
        return Err(GateError::NotAGate);
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;

    let mut tlvs = &body[addresses..];
    while let [kind, hi, lo, rest @ ..] = tlvs {
        let len = usize::from(u16::from_be_bytes([*hi, *lo]));
        if rest.len() < len {
            return Err(GateError::NotAGate);
        }
        let (value, next) = rest.split_at(len);
        if *kind == TLV_UNIQUE_ID {
            return if token.matches(value) { Ok(()) } else { Err(GateError::BadToken) };
        }
        tlvs = next;
    }
    Err(GateError::BadToken)
}

/// Builds the header HAProxy would send. For tests and diagnostics.
pub fn preamble(token: &GateToken) -> Vec<u8> {
    let id = token.0.as_bytes();
    let mut out = SIGNATURE.to_vec();
    out.extend([VERSION_2_PROXY, 0x11]);
    out.extend((12 + 3 + id.len() as u16).to_be_bytes());
    out.extend([127, 0, 0, 1, 127, 0, 0, 1, 0xC0, 0, 0x1F, 0x90]);
    out.push(TLV_UNIQUE_ID);
    out.extend((id.len() as u16).to_be_bytes());
    out.extend(id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn accepts_the_right_token_and_leaves_payload() {
        let token = GateToken::random();
        let mut data = preamble(&token);
        data.extend(b"CONNECT");
        let mut s = &data[..];
        authenticate(&mut s, &token).await.unwrap();
        assert_eq!(s, b"CONNECT");
    }

    #[tokio::test]
    async fn rejects_everything_else() {
        let token = GateToken::random();
        let check = async |data: Vec<u8>| authenticate(&mut &data[..], &token).await;
        assert!(matches!(check(preamble(&GateToken::random())).await, Err(GateError::BadToken)));
        assert!(matches!(check(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec()).await, Err(GateError::NotAGate)));
        // Header without any TLV.
        let mut bare = preamble(&token)[..28].to_vec();
        bare[14..16].copy_from_slice(&12u16.to_be_bytes());
        assert!(matches!(check(bare).await, Err(GateError::BadToken)));
        // Declared TLV length runs past the header.
        let mut cut = preamble(&token);
        cut[30] = 0xff;
        assert!(matches!(check(cut).await, Err(GateError::NotAGate)));
        // Oversized header.
        let mut big = preamble(&token);
        big[14..16].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(matches!(check(big).await, Err(GateError::NotAGate)));
    }

    #[test]
    fn tokens_are_random_and_redacted() {
        let (a, b) = (GateToken::random(), GateToken::random());
        assert_ne!(a.expose(), b.expose());
        assert_eq!(a.expose().len(), 32);
        assert_eq!(format!("{a:?}"), "GateToken(***)");
    }
}
