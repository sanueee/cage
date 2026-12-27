//! Provider adapters and grading.
//!
//! Answers are read field by field from untyped JSON: a field that is missing
//! or has changed its type becomes `None` and does not spoil the rest.
//!
//! Documentation the adapters follow (checked in December 2026):
//! - <https://ipapi.is/developers.html>
//! - <https://proxycheck.io/api/> (v3)
//! - <https://www.ipqualityscore.com/documentation/proxy-detection-api/overview>
//! - <https://cleanip.io/en-US/api-docs> (v2)

use std::{net::IpAddr, time::Duration};

use cage_core::{ProxyEndpoint, Secret, config::Provider};
use hyper::{
    HeaderMap, StatusCode,
    header::{AUTHORIZATION, HeaderName, HeaderValue},
};
use serde_json::Value;
use url::Url;

use crate::{CheckError, Grade, IpReport, clean, http};

/// Asks the provider about `ip`. The request itself travels through `proxy`,
/// so the provider never sees the user's own address next to it. Returns
/// `Ok(None)` for [`Provider::None`]. Errors never contain the key.
pub async fn reputation(
    proxy: &ProxyEndpoint,
    provider: Provider,
    key: Option<&Secret>,
    ip: IpAddr,
    timeout: Duration,
) -> Result<Option<IpReport>, CheckError> {
    let service = match provider {
        Provider::None => return Ok(None),
        Provider::IpapiIs => Service::IpapiIs,
        Provider::ProxycheckIo => Service::ProxycheckIo,
        Provider::IpQualityScore => Service::IpQualityScore,
        Provider::CleanIp => Service::CleanIp,
    };
    ask(service, service.base(), proxy, key, ip, timeout).await.map(Some)
}

#[derive(Debug, Clone, Copy)]
enum Service {
    IpapiIs,
    ProxycheckIo,
    IpQualityScore,
    CleanIp,
}

async fn ask(
    service: Service,
    base: &str,
    proxy: &ProxyEndpoint,
    key: Option<&Secret>,
    ip: IpAddr,
    timeout: Duration,
) -> Result<IpReport, CheckError> {
    // Keys read from a file usually end with a newline.
    let key = key.map(|k| k.expose().trim()).filter(|k| !k.is_empty());
    let (url, headers) = service.request(base, key, ip)?;
    let reply = http::get(proxy, &url, headers, |_| true, timeout).await?;
    service.read(reply.status, &reply.body, key, ip)
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::IpapiIs => "ipapi.is",
            Self::ProxycheckIo => "proxycheck.io",
            Self::IpQualityScore => "ipqualityscore",
            Self::CleanIp => "cleanip.io",
        }
    }

    fn base(self) -> &'static str {
        match self {
            Self::IpapiIs => "https://api.ipapi.is",
            Self::ProxycheckIo => "https://proxycheck.io",
            Self::IpQualityScore => "https://www.ipqualityscore.com",
            Self::CleanIp => "https://api.cleanip.io",
        }
    }

    fn request(self, base: &str, key: Option<&str>, ip: IpAddr) -> Result<(Url, HeaderMap), CheckError> {
        let fail = |why: &str| CheckError::Http(format!("{}: {why}", self.name()));
        if key.is_some_and(|k| !k.bytes().all(|b| b.is_ascii_graphic())) {
            return Err(fail("the API key contains characters that are not allowed"));
        }
        let path = match self {
            Self::IpapiIs => format!("/?q={ip}"),
            Self::ProxycheckIo => format!("/v3/{ip}"),
            Self::IpQualityScore => format!("/api/json/ip?ip={ip}"),
            Self::CleanIp => format!("/api/v2/{ip}"),
        };
        let mut url = Url::parse(&format!("{base}{path}")).map_err(|_| fail("invalid service address"))?;
        let mut headers = HeaderMap::new();
        let mut secret_header = |name: HeaderName, value: String| -> Result<(), CheckError> {
            let mut value = HeaderValue::try_from(value).map_err(|_| fail("the API key cannot be sent in a header"))?;
            value.set_sensitive(true);
            headers.insert(name, value);
            Ok(())
        };
        match (self, key) {
            (Self::IpapiIs, Some(key)) => secret_header(AUTHORIZATION, format!("Bearer {key}"))?,
            (Self::IpQualityScore, Some(key)) => secret_header(HeaderName::from_static("ipqs-key"), key.into())?,
            (Self::CleanIp, Some(key)) => secret_header(HeaderName::from_static("x-api-key"), key.into())?,
            (Self::IpQualityScore | Self::CleanIp, None) => {
                return Err(fail("an API key is needed, set it in reputation.api_key"));
            }
            // The only place this provider accepts a key is the URL.
            (Self::ProxycheckIo, Some(key)) => {
                url.query_pairs_mut().append_pair("key", key);
            }
            (_, None) => {}
        }
        Ok((url, headers))
    }

    fn read(self, status: StatusCode, body: &[u8], key: Option<&str>, ip: IpAddr) -> Result<IpReport, CheckError> {
        let name = self.name();
        let json: Value = serde_json::from_slice(body).unwrap_or_default();
        let (refused, message) = match self {
            Self::IpapiIs => (!json["error"].is_null(), &json["error"]),
            Self::ProxycheckIo => (matches!(json["status"].as_str(), Some("denied" | "error")), &json["message"]),
            Self::IpQualityScore => (flag(&json["success"]) == Some(false), &json["message"]),
            Self::CleanIp => (flag(&json["ok"]) == Some(false), &json["error"]),
        };
        if refused || !status.is_success() {
            let reason = match status.as_u16() {
                401 | 403 if key.is_some() => "access denied, check the API key".into(),
                401 | 403 => "access denied, try setting an API key".into(),
                429 => "request limit used up".into(),
                _ if status.is_success() => "request rejected".into(),
                code => format!("the service answered HTTP {code}"),
            };
            // The message may echo the key, so it is cut out before shortening.
            let said = clean(message.as_str().unwrap_or_default(), usize::MAX);
            let said = key.map_or(said.clone(), |key| said.replace(key, "***"));
            return Err(CheckError::Http(match clean(&said, 160) {
                said if said.is_empty() => format!("{name}: {reason}"),
                said => format!("{name}: {reason} (service response: {said})"),
            }));
        }
        let Some(object) = json.as_object() else {
            // Not quoted: the key could be in there in some escaped form.
            return Err(CheckError::Body(format!("{name}: the response is not JSON")));
        };
        let report = match self {
            Self::IpapiIs => ipapi_is(&json, ip),
            // The entry is keyed by the address, but IPv6 has many spellings.
            Self::ProxycheckIo => match object.values().find(|v| v.is_object()) {
                Some(entry) => proxycheck_io(entry, ip),
                None => return Err(CheckError::Body(format!("{name}: the response has no data about the address"))),
            },
            Self::IpQualityScore => ip_quality_score(&json, ip),
            Self::CleanIp => clean_ip(&json, ip),
        };
        // A service that grades on its own knows more than the report shows.
        let given = match self {
            Self::CleanIp => given_grade(&json["score"]["grade"]),
            _ => None,
        };
        Ok(IpReport { grade: given.unwrap_or_else(|| grade(&report)), ..report })
    }
}

/// With a key `company`, `asn` and `location` are objects. Without one the
/// answer is short: `company` and `asn` are strings, the place is at the top
/// level and there are no detection flags at all.
fn ipapi_is(json: &Value, ip: IpAddr) -> IpReport {
    let (company, asn, place) = (&json["company"], &json["asn"], &json["location"]);
    IpReport {
        asn: as_number(&asn["asn"]).or_else(|| as_number(asn)),
        org: text(&company["name"]).or_else(|| text(company)).or_else(|| text(&asn["org"])),
        country: text(&place["country_code"]).or_else(|| text(&json["country"])),
        city: text(&place["city"]).or_else(|| text(&json["city"])),
        datacenter: flag(&json["is_datacenter"]),
        vpn: flag(&json["is_vpn"]),
        proxy: flag(&json["is_proxy"]),
        tor: flag(&json["is_tor"]),
        abuser: flag(&json["is_abuser"]),
        // `abuser_score` rates the whole network, not the address.
        ..blank(ip)
    }
}

fn proxycheck_io(json: &Value, ip: IpAddr) -> IpReport {
    let (network, place, found) = (&json["network"], &json["location"], &json["detections"]);
    let attacks = json["attack_history"].as_object();
    let attacked = attacks.map(|a| a.values().any(|count| number(count).is_some_and(|n| n > 0.0)));
    let (vpn, proxy) = (flag(&found["vpn"]), flag(&found["proxy"]));
    // Any detected proxy gets a risk close to 100 here. The number only repeats
    // the flag, and would turn every proxy into an `F` whatever its history.
    let risk = score(&found["risk"]).filter(|_| any([vpn, proxy]) != Some(true));
    IpReport {
        asn: as_number(&network["asn"]),
        org: text(&network["organisation"]).or_else(|| text(&network["provider"])),
        country: text(&place["country_code"]).or_else(|| text(&place["country_name"])),
        city: text(&place["city_name"]),
        datacenter: flag(&found["hosting"]),
        vpn,
        proxy,
        tor: flag(&found["tor"]),
        abuser: any([flag(&found["compromised"]), attacked]),
        risk,
        ..blank(ip)
    }
}

fn ip_quality_score(json: &Value, ip: IpAddr) -> IpReport {
    IpReport {
        asn: as_number(&json["ASN"]),
        org: text(&json["organization"]).or_else(|| text(&json["ISP"])),
        country: text(&json["country_code"]),
        city: text(&json["city"]),
        datacenter: match json["connection_type"].as_str() {
            Some("Data Center") => Some(true),
            Some("Residential" | "Corporate" | "Education" | "Mobile") => Some(false),
            _ => None,
        },
        vpn: any([flag(&json["vpn"]), flag(&json["active_vpn"])]),
        proxy: flag(&json["proxy"]),
        tor: any([flag(&json["tor"]), flag(&json["active_tor"])]),
        abuser: any([flag(&json["recent_abuse"]), flag(&json["frequent_abuser"])]),
        risk: score(&json["fraud_score"]),
        ..blank(ip)
    }
}

/// The free plan leaves out the city and every risk except the first three.
/// `null` there means "no data", which is not the same as "not found".
fn clean_ip(json: &Value, ip: IpAddr) -> IpReport {
    let (place, asn, kind, risk) = (&json["location"], &json["asn"], &json["ip_type"], &json["risk"]);
    let usage = kind["usage"].as_str();
    let [threat, compromised] = ["threat_intel", "compromised"].map(|name| flag(&risk[name]));
    let [reports, blocklists] = ["abuse_reports", "blacklists"].map(|name| number(&risk[name]).map(|n| n as u64));
    let named = |name: &str, words: &str| (flag(&risk[name]) == Some(true)).then(|| words.to_owned());
    let s = |n: u64| if n == 1 { "" } else { "s" };
    let findings = [
        named("relay", "relay"),
        named("residential_proxy", "residential proxy"),
        named("crawler", "crawler"),
        named("threat_intel", "threat intelligence"),
        named("compromised", "compromised device"),
        reports.filter(|n| *n > 0).map(|n| format!("{n} abuse report{}", s(n))),
        blocklists.filter(|n| *n > 0).map(|n| format!("on {n} blocklist{}", s(n))),
        named("range_blacklisted", "blocklisted range"),
    ];
    IpReport {
        asn: as_number(&asn["number"]),
        org: text(&asn["name"]),
        country: text(&place["country"]).or_else(|| text(&place["country_code"])),
        city: text(&place["city"]),
        usage: text(&kind["usage_label"]).or_else(|| text(&kind["usage"])).filter(|_| usage != Some("unknown")),
        datacenter: match usage {
            Some("datacenter") => Some(true),
            Some("residential" | "mobile" | "business" | "education" | "government") => Some(false),
            _ => None,
        },
        vpn: flag(&risk["vpn"]),
        proxy: flag(&risk["proxy"]),
        tor: flag(&risk["tor"]),
        abuser: any([threat, compromised, reports.map(|n| n > 0), blocklists.map(|n| n > 0)]),
        findings: findings.into_iter().flatten().collect(),
        purity: score(&json["score"]["value"]),
        ..blank(ip)
    }
}

fn given_grade(value: &Value) -> Option<Grade> {
    Some(match value.as_str()? {
        "A+" => Grade::APlus,
        "A" => Grade::A,
        "B" => Grade::B,
        "C" => Grade::C,
        "D" => Grade::D,
        "F" => Grade::F,
        _ => return None,
    })
}

/// The report about an address nothing is known about.
fn blank(ip: IpAddr) -> IpReport {
    IpReport {
        ip,
        asn: None,
        org: None,
        country: None,
        city: None,
        usage: None,
        datacenter: None,
        vpn: None,
        proxy: None,
        tor: None,
        abuser: None,
        findings: Vec::new(),
        risk: None,
        purity: None,
        grade: Grade::B,
    }
}

/// Used when the service gives no grade of its own. The first matching row
/// wins. `None` never matches a row, so an unknown field neither lowers the
/// grade nor earns an `A`.
///
/// | Grade | Condition                              | Meaning                    |
/// |-------|----------------------------------------|----------------------------|
/// | F     | Tor, or risk of 90 and more            | blocked almost everywhere  |
/// | D     | abuse reports, or risk of 75 and more  | often blocked              |
/// | C     | known VPN or proxy, any other finding  | extra checks are likely    |
/// | A     | known not to be a datacenter           | clean home or mobile       |
/// | B     | everything else                        | clean datacenter, unknown  |
///
/// 75 and 90 are the "suspicious" and "high risk" marks of IPQualityScore;
/// proxycheck.io advises denying access above 75.
fn grade(report: &IpReport) -> Grade {
    let risk = report.risk.unwrap_or(0);
    let yes = |field: Option<bool>| field == Some(true);
    if yes(report.tor) || risk >= 90 {
        Grade::F
    } else if yes(report.abuser) || risk >= 75 {
        Grade::D
    } else if yes(report.vpn) || yes(report.proxy) || !report.findings.is_empty() {
        Grade::C
    } else if report.datacenter == Some(false) {
        Grade::A
    } else {
        Grade::B
    }
}

/// `Some(true)` if any source says yes, `None` if none of them says anything.
fn any<const N: usize>(sources: [Option<bool>; N]) -> Option<bool> {
    sources.into_iter().flatten().reduce(|a, b| a || b)
}

fn text(value: &Value) -> Option<String> {
    let text = clean(value.as_str()?, 80);
    (!text.is_empty() && text != "N/A").then_some(text)
}

fn flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "yes" => Some(true),
            "false" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::String(s) => s.trim().parse().ok().filter(|n: &f64| n.is_finite()),
        other => other.as_f64(),
    }
}

fn score(value: &Value) -> Option<u8> {
    number(value).map(|n| n.round().clamp(0.0, 100.0) as u8)
}

/// Accepts `13335`, `"13335"`, `"AS13335"` and `"AS13335 Cloudflare, Inc."`.
fn as_number(value: &Value) -> Option<u32> {
    match value {
        Value::String(s) => {
            let s = s.trim();
            let digits = s.strip_prefix("AS").unwrap_or(s);
            digits.split_whitespace().next()?.parse().ok()
        }
        other => other.as_u64()?.try_into().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, origin, proxy};

    const KEY: &str = "111111-aBcDeF-333333";
    const LIMIT: Duration = Duration::from_secs(5);
    const ALL: [Service; 4] = [Service::IpapiIs, Service::ProxycheckIo, Service::IpQualityScore, Service::CleanIp];

    fn ip() -> IpAddr {
        "107.174.138.172".parse().unwrap()
    }

    fn read(service: Service, status: u16, body: &str) -> Result<IpReport, CheckError> {
        service.read(StatusCode::from_u16(status).unwrap(), body.as_bytes(), Some(KEY), ip())
    }

    /// From <https://ipapi.is/developers.html>, shortened.
    const IPAPI_IS: &str = r#"{
        "ip": "107.174.138.172", "rir": "ARIN", "is_bogon": false, "is_mobile": false, "is_crawler": false,
        "is_datacenter": true, "is_tor": true, "is_proxy": false, "is_vpn": false, "is_abuser": true,
        "datacenter": {"datacenter": "HostPapa", "domain": "hostpapa.com", "network": "107.172.0.0 - 107.175.255.255"},
        "abuser": {"source_count": 3, "total_sources": 54},
        "company": {"name": "VPS ACE", "abuser_score": "0.1016 (High)", "domain": "vpsace.com", "type": "business"},
        "asn": {"asn": 36352, "abuser_score": "0.0374 (High)", "route": "107.174.138.0/24", "org": "HostPapa"},
        "location": {"country": "United States", "country_code": "US", "state": "New York", "city": "Buffalo"},
        "elapsed_ms": 0.05}"#;

    /// The keyless answer from the same page.
    const IPAPI_IS_KEYLESS: &str = r#"{
        "ip": "82.66.115.249", "hostname": "82-66-115-249.subs.proxad.net", "is_bogon": false,
        "company": "Proxad / Free SAS", "asn": "AS12322 Free SAS", "city": "Rennes", "region": "Brittany",
        "country": "France", "lat": 48.11198, "lon": -1.67429, "timezone": "Europe/Paris",
        "docs": "https://ipapi.is/free-tier.html?ref=api"}"#;

    /// From the v3 test console on <https://proxycheck.io/api/>, shortened.
    const PROXYCHECK_IO: &str = r#"{"status": "ok", "185.59.221.75": {
        "network": {"asn": "AS60068", "range": "185.59.221.0/24", "provider": "Datacamp Limited",
            "organisation": "CDN77 - London POP", "type": "Hosting"},
        "location": {"country_name": "United Kingdom", "country_code": "GB", "city_name": "London"},
        "detections": {"proxy": false, "vpn": true, "compromised": true, "scraper": false, "tor": false,
            "hosting": true, "anonymous": true, "risk": 100, "confidence": 95, "times_seen": 30},
        "attack_history": {"login_attempt": 300}, "operator": {"name": "IVPN"}}, "query_time": 5}"#;

    /// From the IPQualityScore overview page, shortened.
    const IP_QUALITY_SCORE: &str = r#"{
        "message": "Success.", "success": true, "proxy": false, "ISP": "Mediacom Cable",
        "organization": "Mediacom Cable", "ASN": 30036, "host": "192-0-2-110.client.mchsi.com", "country_code": "US",
        "city": "Houston", "region": "Texas", "is_crawler": false, "connection_type": "Residential", "vpn": false,
        "tor": false, "active_vpn": false, "active_tor": false, "recent_abuse": true, "frequent_abuser": false,
        "abuse_velocity": "medium", "mobile": false, "fraud_score": 25, "request_id": "0w8WYS"}"#;

    /// From <https://cleanip.io/en-US/api-docs>, shortened.
    const CLEAN_IP: &str = r#"{
        "ok": true, "ip": "8.8.8.8", "ip_version": "IPv4",
        "location": {"country": "United States", "country_code": "US", "region": "California", "city": "Mountain View"},
        "asn": {"number": 15169, "name": "Google LLC", "type": "hosting", "type_label": "Hosting"},
        "ip_type": {"origin": "dns", "origin_label": "Public DNS", "usage": "datacenter",
            "usage_label": "Datacenter IP"},
        "score": {"value": 71, "grade": "B"},
        "risk": {"proxy": false, "vpn": false, "tor": false, "relay": false, "residential_proxy": false,
            "crawler": false, "threat_intel": true, "compromised": false, "abuse_reports": 187, "blacklists": 0,
            "range_blacklisted": false},
        "scenarios": [{"key": "ai", "name": "AI apps", "score": 63, "status": "caution"}]}"#;

    #[test]
    fn proxycheck_risk_does_not_repeat_the_proxy_flag() {
        let answer = |proxy: bool, risk: u8| {
            let body =
                format!(r#"{{"status": "ok", "1.1.1.1": {{"detections": {{"proxy": {proxy}, "risk": {risk}}}}}}}"#);
            read(Service::ProxycheckIo, 200, &body).unwrap()
        };
        assert_eq!((answer(true, 100).risk, answer(true, 100).grade), (None, Grade::C));
        assert_eq!((answer(false, 80).risk, answer(false, 80).grade), (Some(80), Grade::D));
    }

    #[test]
    fn reads_documented_answers() {
        assert_eq!(
            read(Service::IpapiIs, 200, IPAPI_IS).unwrap(),
            IpReport {
                ip: ip(),
                asn: Some(36352),
                org: Some("VPS ACE".into()),
                country: Some("US".into()),
                city: Some("Buffalo".into()),
                datacenter: Some(true),
                vpn: Some(false),
                proxy: Some(false),
                tor: Some(true),
                abuser: Some(true),
                risk: None,
                grade: Grade::F,
                ..blank(ip())
            }
        );
        assert_eq!(
            read(Service::ProxycheckIo, 200, PROXYCHECK_IO).unwrap(),
            IpReport {
                ip: ip(),
                asn: Some(60068),
                org: Some("CDN77 - London POP".into()),
                country: Some("GB".into()),
                city: Some("London".into()),
                datacenter: Some(true),
                vpn: Some(true),
                proxy: Some(false),
                tor: Some(false),
                abuser: Some(true),
                risk: None,
                grade: Grade::D,
                ..blank(ip())
            }
        );
        assert_eq!(
            read(Service::IpQualityScore, 200, IP_QUALITY_SCORE).unwrap(),
            IpReport {
                ip: ip(),
                asn: Some(30036),
                org: Some("Mediacom Cable".into()),
                country: Some("US".into()),
                city: Some("Houston".into()),
                datacenter: Some(false),
                vpn: Some(false),
                proxy: Some(false),
                tor: Some(false),
                abuser: Some(true),
                risk: Some(25),
                grade: Grade::D,
                ..blank(ip())
            }
        );
    }

    #[test]
    fn reads_the_documented_clean_ip_answer() {
        assert_eq!(
            read(Service::CleanIp, 200, CLEAN_IP).unwrap(),
            IpReport {
                ip: ip(),
                asn: Some(15169),
                org: Some("Google LLC".into()),
                country: Some("United States".into()),
                city: Some("Mountain View".into()),
                usage: Some("Datacenter IP".into()),
                datacenter: Some(true),
                vpn: Some(false),
                proxy: Some(false),
                tor: Some(false),
                abuser: Some(true),
                findings: vec!["threat intelligence".into(), "187 abuse reports".into()],
                risk: None,
                purity: Some(71),
                // Given by the service; the table would say `D`.
                grade: Grade::B,
            }
        );
    }

    #[test]
    fn clean_ip_free_plan_answer() {
        let body = r#"{"ok": true, "location": {"country_code": "FR"}, "asn": {"number": 12322, "name": "Free SAS"},
            "ip_type": {"usage": "residential"}, "score": {"value": 97, "grade": "A+"},
            "risk": {"proxy": false, "vpn": null, "tor": false}}"#;
        let report = read(Service::CleanIp, 200, body).unwrap();
        assert_eq!((report.country.as_deref(), report.city.as_deref()), (Some("FR"), None));
        assert_eq!((report.usage.as_deref(), report.datacenter), (Some("residential"), Some(false)));
        assert_eq!((report.proxy, report.vpn, report.tor, report.abuser), (Some(false), None, Some(false), None));
        assert_eq!((report.findings.len(), report.purity, report.grade), (0, Some(97), Grade::APlus));
    }

    #[test]
    fn clean_ip_findings_in_words() {
        let findings = |risk: &str| {
            let report = read(Service::CleanIp, 200, &format!(r#"{{"ok": true, "risk": {risk}}}"#)).unwrap();
            (report.findings.join(", "), report.abuser)
        };
        let all = r#"{"relay": true, "residential_proxy": true, "crawler": true, "threat_intel": true,
            "compromised": true, "abuse_reports": 1, "blacklists": 2, "range_blacklisted": true}"#;
        let words = "relay, residential proxy, crawler, threat intelligence, compromised device, 1 abuse report, \
                     on 2 blocklists, blocklisted range";
        assert_eq!(findings(all), (words.into(), Some(true)));
        let none = r#"{"relay": false, "threat_intel": false, "abuse_reports": 0, "blacklists": 0}"#;
        assert_eq!(findings(none), (String::new(), Some(false)));
        let unknown = r#"{"relay": null, "threat_intel": null, "abuse_reports": null, "blacklists": "many"}"#;
        assert_eq!(findings(unknown), (String::new(), None));
    }

    #[test]
    fn clean_ip_without_a_usable_grade() {
        let read = |fields: &str| read(Service::CleanIp, 200, &format!(r#"{{"ok": true, {fields}}}"#)).unwrap();
        for score in [r#"{"value": 40}"#, r#"{"value": 40, "grade": "S"}"#, r#"{"value": 40, "grade": 5}"#] {
            let graded =
                |rest: &str| read(&format!(r#""score": {score}, "ip_type": {{"usage": "mobile"}}{rest}"#)).grade;
            assert_eq!(graded(""), Grade::A);
            assert_eq!(graded(r#", "risk": {"residential_proxy": true}"#), Grade::C);
            assert_eq!(graded(r#", "risk": {"abuse_reports": 3}"#), Grade::D);
        }
        // An answer that says nothing is not a verdict, a score alone is one.
        let empty = read(r#""ip_type": {"usage": "unknown", "usage_label": "Unknown"}, "risk": {"proxy": null}"#);
        assert_eq!(empty, blank(ip()));
        assert!(!empty.has_signals());
        assert!(read(r#""score": {"value": 40}"#).has_signals());
        assert!(read(r#""risk": {"relay": true}"#).has_signals());
    }

    #[test]
    fn keyless_ipapi_is_answer_has_no_signals() {
        let report = read(Service::IpapiIs, 200, IPAPI_IS_KEYLESS).unwrap();
        assert_eq!((report.asn, report.org.as_deref()), (Some(12322), Some("Proxad / Free SAS")));
        assert_eq!((report.country.as_deref(), report.city.as_deref()), (Some("France"), Some("Rennes")));
        assert!(!report.has_signals());
        assert!(read(Service::IpapiIs, 200, IPAPI_IS).unwrap().has_signals());
    }

    #[test]
    fn tolerates_changed_types() {
        let body = r#"{"success": "true", "ASN": "AS30036", "fraud_score": "74.6", "vpn": "yes", "tor": 7,
            "city": ["x"], "organization": "N/A", "ISP": null, "connection_type": "Satellite", "new": {}}"#;
        let report = read(Service::IpQualityScore, 200, body).unwrap();
        assert_eq!((report.asn, report.risk, report.vpn), (Some(30036), Some(75), Some(true)));
        assert_eq!((report.tor, report.city, report.org, report.datacenter), (None, None, None, None));

        for (raw, expected) in [("250", Some(100)), ("-3", Some(0)), ("\"NaN\"", None), ("null", None), ("{}", None)] {
            let report = read(Service::IpQualityScore, 200, &format!(r#"{{"fraud_score": {raw}}}"#)).unwrap();
            assert_eq!(report.risk, expected, "{raw}");
        }
        let report = read(Service::ProxycheckIo, 200, r#"{"status": "warning", "::1": {"detections": null}}"#).unwrap();
        assert_eq!(report, blank(ip()));
    }

    #[test]
    fn names_are_safe_to_print() {
        let body = r#"{"company": {"name": "Evil\u001b[2J\u202e\nCorp"}, "location": {"city": "\u0007"}}"#;
        let report = read(Service::IpapiIs, 200, body).unwrap();
        assert_eq!((report.org.as_deref(), report.city), (Some("Evil[2J Corp"), None));
    }

    #[test]
    fn refusals_are_explained() {
        let fail = |service, status, body: &str| match read(service, status, body).unwrap_err() {
            CheckError::Http(text) => text,
            other => panic!("{other:?}"),
        };
        let body = r#"{"error": "Invalid API key", "error_code": "ERR_FORBIDDEN_INVALID_API_KEY"}"#;
        assert_eq!(
            fail(Service::IpapiIs, 403, body),
            "ipapi.is: access denied, check the API key (service response: Invalid API key)"
        );
        let body = r#"{"status": "denied", "message": "1,000 Free queries exhausted."}"#;
        assert_eq!(
            fail(Service::ProxycheckIo, 429, body),
            "proxycheck.io: request limit used up (service response: 1,000 Free queries exhausted.)"
        );
        // IPQualityScore reports errors with status 200.
        let body = r#"{"success": false, "message": "You have insufficient credits to make this query."}"#;
        assert_eq!(
            fail(Service::IpQualityScore, 200, body),
            "ipqualityscore: request rejected (service response: You have insufficient credits to make this query.)"
        );
        let body = r#"{"ok": false, "error": "Invalid API key.", "code": "invalid_api_key"}"#;
        assert_eq!(
            fail(Service::CleanIp, 401, body),
            "cleanip.io: access denied, check the API key (service response: Invalid API key.)"
        );
        let body = r#"{"ok": false, "error": "Daily quota used up.", "code": "ip_quota_daily"}"#;
        assert_eq!(
            fail(Service::CleanIp, 429, body),
            "cleanip.io: request limit used up (service response: Daily quota used up.)"
        );
        assert_eq!(fail(Service::IpapiIs, 502, "<html>"), "ipapi.is: the service answered HTTP 502");
        for service in ALL {
            assert!(matches!(read(service, 200, "[1]"), Err(CheckError::Body(_))));
        }
    }

    #[test]
    fn errors_never_contain_the_key() {
        let long = format!("{}{KEY}", "x".repeat(150));
        // The key split by a character that is dropped before printing.
        let split = format!("{}\\u0000{}", &KEY[..9], &KEY[9..]);
        for service in ALL {
            for said in [KEY, &long, &split] {
                for (status, body) in [
                    (403, format!(r#"{{"error": "bad key {said}", "message": "bad key {said}"}}"#)),
                    (
                        200,
                        format!(
                            r#"{{"error": "{said}", "message": "{said}", "status": "denied", "success": false, "ok": false}}"#
                        ),
                    ),
                    (200, format!("bad key {said}")),
                ] {
                    let e = read(service, status, &body).unwrap_err();
                    let shown = format!("{e} {e:?}");
                    // A cut-off beginning of the key would be a leak as well.
                    assert!(!shown.contains(&KEY[..6]), "{shown}");
                }
            }
            let e = service.request("https://example.com", Some("secret\nkey"), ip()).unwrap_err();
            assert!(!format!("{e} {e:?}").contains("secret"));
        }
    }

    #[tokio::test]
    async fn the_key_travels_where_the_provider_expects_it() {
        for (service, body, line, header) in [
            (Service::IpapiIs, IPAPI_IS, "GET /?q=107.174.138.172 HTTP/1.1", Some("authorization: Bearer ")),
            (Service::ProxycheckIo, PROXYCHECK_IO, "GET /v3/107.174.138.172?key=111111-aBcDeF-333333 HTTP/1.1", None),
            (
                Service::IpQualityScore,
                IP_QUALITY_SCORE,
                "GET /api/json/ip?ip=107.174.138.172 HTTP/1.1",
                Some("ipqs-key: "),
            ),
            (Service::CleanIp, CLEAN_IP, "GET /api/v2/107.174.138.172 HTTP/1.1", Some("x-api-key: ")),
        ] {
            let origin = origin(answer("200 OK", body)).await;
            let proxy = proxy(origin.addr, Duration::ZERO).await;
            let key = Secret::new(format!("{KEY}\n"));
            let base = "http://provider.test";
            let report = ask(service, base, &proxy, Some(&key), ip(), LIMIT).await.unwrap();
            assert!(report.has_signals());
            let head = origin.requests.lock().unwrap().remove(0);
            assert_eq!(head.lines().next(), Some(line));
            assert_eq!(head.matches(KEY).count(), 1);
            if let Some(header) = header {
                assert!(head.contains(&format!("\r\n{header}{KEY}\r\n")), "{head}");
            }
        }
    }

    #[tokio::test]
    async fn missing_key_and_disabled_provider() {
        let proxy = ProxyEndpoint::parse("127.0.0.1:1").unwrap();
        assert!(matches!(reputation(&proxy, Provider::None, None, ip(), LIMIT).await, Ok(None)));
        let blank = Secret::new(" \n");
        for provider in [Provider::IpQualityScore, Provider::CleanIp] {
            for key in [None, Some(&blank)] {
                let e = reputation(&proxy, provider, key, ip(), LIMIT).await.unwrap_err();
                assert!(matches!(e, CheckError::Http(text) if text.contains("an API key is needed")));
            }
        }
    }

    #[test]
    fn grades() {
        let with = |change: fn(&mut IpReport)| {
            let mut report = blank(ip());
            change(&mut report);
            grade(&report)
        };
        assert_eq!(with(|_| {}), Grade::B);
        assert_eq!(with(|r| r.datacenter = Some(true)), Grade::B);
        assert_eq!(with(|r| r.datacenter = Some(false)), Grade::A);
        assert_eq!(with(|r| (r.datacenter, r.risk) = (Some(false), Some(74))), Grade::A);
        assert_eq!(with(|r| (r.datacenter, r.vpn) = (Some(false), Some(true))), Grade::C);
        assert_eq!(with(|r| (r.proxy, r.risk) = (Some(true), Some(74))), Grade::C);
        assert_eq!(with(|r| (r.datacenter, r.risk) = (Some(false), Some(75))), Grade::D);
        assert_eq!(with(|r| (r.vpn, r.abuser) = (Some(true), Some(true))), Grade::D);
        assert_eq!(with(|r| r.risk = Some(89)), Grade::D);
        assert_eq!(with(|r| r.risk = Some(90)), Grade::F);
        assert_eq!(with(|r| (r.tor, r.risk) = (Some(true), Some(0))), Grade::F);
        // Known "no" answers do not make up for an unknown network type.
        assert_eq!(
            with(|r| (r.vpn, r.proxy, r.tor, r.abuser) = (Some(false), Some(false), Some(false), Some(false))),
            Grade::B
        );
    }
}
