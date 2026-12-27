//! Liveness checks and the external IP.

use std::{net::IpAddr, time::Duration};

use cage_core::ProxyEndpoint;
use futures_util::{StreamExt, stream};
use hyper::{HeaderMap, StatusCode};
use serde_json::Value;

use crate::{CheckError, CheckOptions, Liveness, clean, http};

/// Checks every proxy in parallel. `on_result` is called as results arrive;
/// the returned list has live proxies first, fastest at the top.
pub async fn check_pool(
    proxies: &[ProxyEndpoint],
    opts: &CheckOptions,
    mut on_result: impl FnMut(&Liveness),
) -> Vec<Liveness> {
    let check = |(index, proxy)| async move { Liveness { index, latency: check_one(proxy, opts).await } };
    // Collected first: a stream that still holds the closure is not `Send`.
    let checks: Vec<_> = proxies.iter().enumerate().map(check).collect();
    let mut results = stream::iter(checks).buffer_unordered(opts.concurrency.max(1));
    let mut done = Vec::with_capacity(proxies.len());
    while let Some(result) = results.next().await {
        on_result(&result);
        done.push(result);
    }
    done.sort_by_key(|r| match r.latency {
        Ok(latency) => (false, latency, r.index),
        Err(_) => (true, Duration::ZERO, r.index),
    });
    done
}

/// Latency of a single proxy.
pub async fn check_one(proxy: &ProxyEndpoint, opts: &CheckOptions) -> Result<Duration, CheckError> {
    let no_content = |status| status == StatusCode::NO_CONTENT;
    let reply = http::get(proxy, &opts.liveness_url, HeaderMap::new(), no_content, opts.timeout).await?;
    Ok(reply.latency)
}

/// External IP as seen through the proxy.
pub async fn external_ip(proxy: &ProxyEndpoint, opts: &CheckOptions) -> Result<IpAddr, CheckError> {
    let success = |status: StatusCode| status.is_success();
    let reply = http::get(proxy, &opts.ip_check_url, HeaderMap::new(), success, opts.timeout).await?;
    parse_ip(&reply.body)
}

fn parse_ip(body: &[u8]) -> Result<IpAddr, CheckError> {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    let from_json = || serde_json::from_str::<Value>(text).ok()?.get("ip")?.as_str()?.trim().parse().ok();
    // Dual-stack servers may report IPv4 clients as `::ffff:a.b.c.d`.
    text.parse().ok().or_else(from_json).map(|ip: IpAddr| ip.to_canonical()).ok_or_else(|| {
        CheckError::Body(match clean(text, 60) {
            shown if shown.is_empty() => "got an empty response instead of an IP address".into(),
            shown => format!("got this instead of an IP address: {shown}"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PASS, answer, hanging_proxy, origin, proxy, stuck_origin};
    use cage_net::socks::SocksError;
    use tokio::time::Instant;

    const SLOW: Duration = Duration::from_millis(200);

    /// The name does not exist, so it has to reach the proxy unresolved.
    fn options() -> CheckOptions {
        CheckOptions {
            liveness_url: "http://live.test:8080/generate_204?x=1".parse().unwrap(),
            ip_check_url: "http://ip.test/".parse().unwrap(),
            timeout: Duration::from_secs(5),
            concurrency: 8,
        }
    }

    fn wrong_password(proxy: &ProxyEndpoint) -> ProxyEndpoint {
        ProxyEndpoint::parse(&format!("{}:bob:not-{PASS}", proxy.addr)).unwrap()
    }

    async fn ip_from(answer: impl Into<Vec<u8>>) -> Result<IpAddr, CheckError> {
        let origin = origin(answer).await;
        external_ip(&proxy(origin.addr, Duration::ZERO).await, &options()).await
    }

    #[tokio::test]
    async fn orders_live_by_latency_then_dead_by_index() {
        let good = origin(answer("204 No Content", "")).await;
        let page = origin(answer("200 OK", "<html>captive portal</html>")).await;
        let pool = [
            wrong_password(&proxy(good.addr, Duration::ZERO).await),
            proxy(good.addr, SLOW * 2).await,
            proxy(page.addr, Duration::ZERO).await,
            proxy(good.addr, Duration::ZERO).await,
            proxy(good.addr, SLOW).await,
        ];
        let mut seen = Vec::new();
        let done = check_pool(&pool, &options(), |r| seen.push(r.index)).await;
        assert_eq!(done.iter().map(|r| r.index).collect::<Vec<_>>(), [3, 4, 1, 0, 2]);
        assert!(done[1].latency.as_ref().unwrap() >= &SLOW);
        let shown = format!("{:?}", done[3].latency);
        assert!(matches!(done[3].latency, Err(CheckError::Socks(SocksError::AuthRejected))));
        assert!(!shown.contains(PASS));
        assert!(matches!(done[4].latency, Err(CheckError::Status(200))));
        seen.sort();
        assert_eq!(seen, [0, 1, 2, 3, 4], "every proxy is reported exactly once");
    }

    #[tokio::test]
    async fn a_hanging_proxy_does_not_delay_the_others() {
        let good = origin(answer("204 No Content", "")).await;
        let (hanging, _listener) = hanging_proxy().await;
        let mut pool = vec![hanging];
        for _ in 0..4 {
            pool.push(proxy(good.addr, Duration::ZERO).await);
        }
        let opts = CheckOptions { timeout: Duration::from_secs(1), concurrency: 2, ..options() };
        let start = Instant::now();
        let mut seen = Vec::new();
        let done = check_pool(&pool, &opts, |r| seen.push((r.index, start.elapsed()))).await;
        let (last, others) = seen.split_last().unwrap();
        assert_eq!(last.0, 0);
        assert!(others.iter().all(|(_, at)| *at < opts.timeout), "{seen:?}");
        assert!(matches!(done[4].latency, Err(CheckError::Socks(SocksError::Timeout(_)))));
    }

    #[tokio::test]
    async fn empty_pool_and_zero_concurrency() {
        let opts = CheckOptions { concurrency: 0, ..options() };
        assert!(check_pool(&[], &opts, |_| panic!("nothing to report")).await.is_empty());
        let good = origin(answer("204 No Content", "")).await;
        let pool = [proxy(good.addr, Duration::ZERO).await];
        // Spawning proves that the future is `Send`.
        let done = tokio::spawn(async move { check_pool(&pool, &opts, |_| {}).await }).await.unwrap();
        assert!(done[0].latency.is_ok());
    }

    #[tokio::test]
    async fn sends_a_plain_request() {
        let origin = origin(answer("204 No Content", "")).await;
        check_one(&proxy(origin.addr, Duration::ZERO).await, &options()).await.unwrap();
        let head = origin.requests.lock().unwrap()[0].to_lowercase();
        assert!(head.starts_with("get /generate_204?x=1 http/1.1\r\n"), "{head}");
        let agent = concat!("user-agent: cage/", env!("CARGO_PKG_VERSION"));
        for line in ["host: live.test:8080", agent, "connection: close"] {
            assert!(head.contains(&format!("\r\n{line}\r\n")), "{line} in {head}");
        }
        assert!(head.contains("\r\naccept: "));
    }

    #[tokio::test]
    async fn the_timeout_covers_the_body() {
        let cut = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n1.2.3";
        assert!(matches!(ip_from(cut).await, Err(CheckError::Http(_))));

        let proxy = proxy(stuck_origin(cut).await, Duration::ZERO).await;
        let opts = CheckOptions { timeout: Duration::from_millis(300), ..options() };
        assert!(matches!(external_ip(&proxy, &opts).await, Err(CheckError::Timeout(_))));
    }

    #[tokio::test]
    async fn https_needs_a_tls_server() {
        let proxy = proxy(stuck_origin("HTTP/1.1 400 Bad Request\r\n\r\n").await, Duration::ZERO).await;
        let opts = CheckOptions { liveness_url: "https://live.test/".parse().unwrap(), ..options() };
        assert!(matches!(check_one(&proxy, &opts).await, Err(CheckError::Tls(_))));
    }

    #[tokio::test]
    async fn accepts_text_and_json_addresses() {
        for (body, expected) in [
            ("203.0.113.7", "203.0.113.7"),
            (" 203.0.113.7\r\n", "203.0.113.7"),
            ("2001:db8::7", "2001:db8::7"),
            ("::ffff:203.0.113.7", "203.0.113.7"),
            (r#"{"ip": "203.0.113.7", "country": "NL"}"#, "203.0.113.7"),
        ] {
            assert_eq!(ip_from(answer("200 OK", body)).await.unwrap().to_string(), expected, "{body}");
        }
    }

    #[tokio::test]
    async fn describes_bad_answers_safely() {
        let text = async |body: &str| match ip_from(answer("200 OK", body)).await.unwrap_err() {
            CheckError::Body(text) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(text("").await, "got an empty response instead of an IP address");
        assert_eq!(
            text("\u{1b}[2J\u{1b}]0;pwned\u{7}\r\nhi").await,
            "got this instead of an IP address: [2J]0;pwned hi"
        );
        for body in ["999.1.1.1", r#"["1.2.3.4"]"#, r#"{"ip": 5}"#, r#"{"origin": "1.2.3.4"}"#] {
            assert!(text(body).await.ends_with(body), "{body}");
        }
        assert!(text(&"я".repeat(5000)).await.chars().count() < 100);
        assert_eq!(text(&"1".repeat(64 * 1024 + 1)).await, "the response is larger than 64 KB");
        assert!(matches!(ip_from(answer("302 Found", "1.2.3.4")).await, Err(CheckError::Status(302))));
        assert!(matches!(ip_from("SSH-2.0-OpenSSH_9.9\r\n\r\n").await, Err(CheckError::Http(_))));
        assert!(matches!(ip_from("").await, Err(CheckError::Http(_))));
    }

    #[tokio::test]
    async fn endless_body_is_cut_off() {
        let mut endless = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        endless.resize(1 << 20, b'1');
        assert!(matches!(ip_from(endless).await, Err(CheckError::Body(_))));
    }
}
