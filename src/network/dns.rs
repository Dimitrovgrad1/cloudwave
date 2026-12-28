//! Resolve only CloudWave's own service hosts. Keep the original host in TLS.
use reqwest::{Client, header, redirect};
use serde::Deserialize;
use std::{net::IpAddr, sync::OnceLock, time::Duration};
use tokio::time::timeout;

const A: u16 = 1;
const CNAME: u16 = 5;
const AAAA: u16 = 28;
const LIMIT: usize = 32 * 1024;

// Conservative global-unicast subset of the IANA special-purpose registries.
// Reject transitional forms, including IPv4-mapped IPv6 and 6to4.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(v) => {
            let [first, second, ..] = v.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

fn addresses(ips: impl Iterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut result = Vec::new();
    for ip in ips {
        if public(ip) && !result.contains(&ip) {
            result.push(ip);
            if result.len() == 16 {
                break;
            }
        }
    }
    result
}

pub(super) async fn lookup(host: &str) -> Vec<IpAddr> {
    if !super::permitted(host) {
        return Vec::new();
    }
    let request = tokio::net::lookup_host((host, 443));
    match timeout(Duration::from_millis(1500), request).await {
        Ok(Ok(addrs)) => addresses(addrs.map(|addr| addr.ip())),
        _ => Vec::new(),
    }
}

#[derive(Deserialize)]
struct Record {
    name: String,
    #[serde(rename = "type")]
    kind: u16,
    #[serde(default)]
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Reply {
    status: u16,
    #[serde(rename = "TC")]
    truncated: bool,
    question: Vec<Record>,
    #[serde(default)]
    answer: Vec<Record>,
}

fn name(s: &str) -> &str {
    s.strip_suffix('.').unwrap_or(s)
}

pub(super) fn valid_name(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn parse(body: &[u8], host: &str, kind: u16) -> Option<Vec<IpAddr>> {
    let reply: Reply = serde_json::from_slice(body).ok()?;
    let [q] = reply.question.as_slice() else {
        return None;
    };
    if reply.status != 0
        || reply.truncated
        || q.kind != kind
        || !name(&q.name).eq_ignore_ascii_case(host)
    {
        return None;
    }
    // CDN aliases may belong to a different domain. Follow only the returned
    // chain from our exact question, never issue a second query for an alias.
    let mut owner = host;
    for _ in 0..=8 {
        let records = reply
            .answer
            .iter()
            .filter(|r| name(&r.name).eq_ignore_ascii_case(owner));
        let mut aliases = records.clone().filter(|r| r.kind == CNAME);
        let Some(alias) = aliases.next() else {
            return Some(addresses(
                records
                    .filter(|r| r.kind == kind)
                    .filter_map(|r| r.data.parse::<IpAddr>().ok())
                    .filter(|ip| matches!((ip, kind), (IpAddr::V4(_), A) | (IpAddr::V6(_), AAAA))),
            ));
        };
        if aliases.next().is_some() || records.clone().any(|r| matches!(r.kind, A | AAAA)) {
            return None;
        }
        owner = name(&alias.data);
        if !valid_name(owner) {
            return None;
        }
    }
    None
}

fn resolver() -> Option<&'static Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // Bootstrap without consulting the failing OS resolver. HTTPS still
            // validates the certificate for cloudflare-dns.com.
            let addrs = [
                "1.1.1.1:443",
                "1.0.0.1:443",
                "[2606:4700:4700::1111]:443",
                "[2606:4700:4700::1001]:443",
            ]
            .map(|addr| addr.parse().expect("static resolver address"));
            let builder = Client::builder();
            #[cfg(all(test, target_os = "linux"))]
            let builder = match std::env::var("CLOUDWAVE_TEST_INTERFACE") {
                Ok(device) => builder.interface(&device),
                Err(_) => builder,
            };
            builder
                .https_only(true)
                .no_proxy()
                .resolve_to_addrs("cloudflare-dns.com", &addrs)
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_millis(2400))
                .build()
                .ok()
        })
        .as_ref()
}

async fn query(client: &Client, host: &str, kind: u16) -> Option<Vec<IpAddr>> {
    let mut response = client
        .get("https://cloudflare-dns.com/dns-query")
        .header(header::ACCEPT, "application/dns-json")
        .query(&[
            ("name", host),
            ("type", if kind == A { "A" } else { "AAAA" }),
        ])
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|n| n > LIMIT as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > LIMIT - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    parse(&body, host, kind)
}

pub(super) async fn fallback(host: &str) -> Vec<IpAddr> {
    if !super::permitted(host) {
        return Vec::new();
    }
    // A media playlist may open many connections to the same edge server.
    // Coalesce lookups and only retain public answers briefly, in RAM.
    use std::{collections::HashMap, sync::Arc, time::Instant};
    use tokio::sync::{Mutex, OnceCell};
    type Answer = (Instant, Arc<OnceCell<Vec<IpAddr>>>);
    static CACHE: OnceLock<Mutex<HashMap<String, Answer>>> = OnceLock::new();
    let cell = {
        let mut entries = CACHE.get_or_init(Default::default).lock().await;
        entries.retain(|_, (when, ips)| {
            when.elapsed() < Duration::from_secs(30) && ips.get().is_none_or(|v| !v.is_empty())
        });
        if entries.len() >= 64 {
            entries.clear()
        }
        entries
            .entry(host.to_owned())
            .or_insert_with(|| (Instant::now(), Arc::default()))
            .1
            .clone()
    };
    cell.get_or_init(|| resolve_external(host)).await.clone()
}

async fn resolve_external(host: &str) -> Vec<IpAddr> {
    let Some(client) = resolver() else {
        return Vec::new();
    };
    let (a, aaaa) = tokio::join!(query(client, host, A), query(client, host, AAAA));
    let mut ips = a.unwrap_or_default();
    ips.extend(aaaa.unwrap_or_default());
    ips
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_global_addresses() {
        for s in [
            "0.0.0.0",
            "10.1.2.3",
            "100.65.0.2",
            "127.0.0.1",
            "169.254.169.254",
            "172.31.1.3",
            "192.168.10.11",
            "192.0.2.1",
            "198.18.1.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.1.2.3",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:8.8.8.8",
            "64:ff9b::a00:1",
            "fe80::1",
            "fc00::1",
            "ff02::1",
            "2001:db8::1",
            "2002:c0a8::1",
            "3fff::1",
        ] {
            assert!(!public(s.parse().unwrap()), "{s}");
        }
        let ips = ["1.1.1.1", "1.1.1.1", "127.0.0.2", "2606:4700:4700::1111"];
        assert_eq!(addresses(ips.iter().map(|s| s.parse().unwrap())).len(), 2);
    }

    #[test]
    fn only_addresses_linked_to_question() {
        let host = "api.soundcloud.com";
        let mut reply = json!({
            "Status":0, "TC":false, "Question":[{"name":"api.soundcloud.com.", "type":1}],
            "Answer":[
                {"name":"cdn.example.", "type":1, "data":"1.1.1.1"},
                {"name":"ignored.example.", "type":1, "data":"8.8.4.4"},
                {"name":"cdn.example.", "type":1, "data":"10.0.0.1"},
                {"name":"api.soundcloud.com.", "type":5, "data":"CDN.example."}
            ]
        });
        let decode = |r: &serde_json::Value| parse(&serde_json::to_vec(r).unwrap(), host, A);
        assert_eq!(decode(&reply), Some(vec![IpAddr::from([1, 1, 1, 1])]));
        assert!(parse(&serde_json::to_vec(&reply).unwrap(), host, AAAA).is_none());
        reply["Answer"][3]["data"] = json!(host);
        assert!(decode(&reply).is_none());
        reply["Answer"][3]["data"] = json!("cdn.example");
        reply["Question"][0]["name"] = json!("ignored.example");
        assert!(decode(&reply).is_none());
    }

    #[tokio::test]
    async fn rejects_external_hosts_without_dns() {
        for host in [
            "localhost",
            "127.0.0.1",
            "unrelated.invalid",
            "soundcloud.com.invalid",
        ] {
            assert!(lookup(host).await.is_empty());
            assert!(fallback(host).await.is_empty());
        }
    }
}
