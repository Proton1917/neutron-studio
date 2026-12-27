//! ProxyService's custom mode and the original Node provider transport use ordered rules.
use reqwest::Url;
use std::net::{IpAddr, Ipv6Addr};

pub(super) fn matches(rules: &str, url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let host = unbracket(host.strip_suffix('.').unwrap_or(host));
    let ip = host.parse::<IpAddr>().ok();
    let local = host == "localhost" || ip.is_some_and(|ip| ip.is_loopback());
    let loopback = local
        || host == "loopback"
        || host.ends_with(".localhost")
        || match ip {
            Some(IpAddr::V4(v4)) => v4.is_unspecified() || v4.is_link_local(),
            Some(IpAddr::V6(v6)) => {
                v6.is_unicast_link_local() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
            None => false,
        };
    let mut defaults = true;
    for rule in rules
        .rsplit([',', ';'])
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        if rule.eq_ignore_ascii_case("<-loopback>") {
            // This directive suppresses implicit defaults. A later explicit exception still wins.
            if loopback || ip == Some(IpAddr::V6(Ipv6Addr::UNSPECIFIED)) {
                return false;
            }
            defaults = false;
        } else if rule == "*" || (rule == "<local>" && local) || matches_host(rule, url, host, ip) {
            return true;
        }
    }
    defaults && (loopback || matches!(host, "localhost6" | "localhost6.localdomain6"))
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

fn address(raw: &str) -> Option<IpAddr> {
    if let Ok(ip) = raw.parse() {
        return Some(ip);
    }
    // The original ipaddr.js parser accepts short IPv4 forms such as 10.1 and 10.0/8.
    if !raw.starts_with(|c: char| c.is_ascii_digit())
        || !raw
            .bytes()
            .all(|c| c.is_ascii_hexdigit() || matches!(c, b'.' | b'x' | b'X'))
    {
        return None;
    }
    Url::parse(&format!("http://{raw}/"))
        .ok()?
        .host_str()?
        .parse()
        .ok()
}

fn matches_host(mut rule: &str, url: &Url, host: &str, ip: Option<IpAddr>) -> bool {
    if let Some((scheme, rest)) = rule.split_once("://") {
        if !scheme.eq_ignore_ascii_case(url.scheme()) {
            return false;
        }
        rule = rest;
    }
    if let Some((network, prefix)) = rule.split_once('/') {
        let Ok(bits) = prefix.parse::<u32>() else {
            return false;
        };
        return match (address(unbracket(network)), ip) {
            (Some(IpAddr::V4(net)), Some(IpAddr::V4(addr))) => {
                (u32::from(net) ^ u32::from(addr)).leading_zeros() >= bits
            }
            (Some(IpAddr::V6(net)), Some(IpAddr::V6(addr))) => {
                (u128::from(net) ^ u128::from(addr)).leading_zeros() >= bits
            }
            _ => false,
        };
    }
    // A trailing decimal group in a bare IPv6 literal is part of the address.
    if let Some((name, port)) = rule.rsplit_once(':')
        && rule.parse::<Ipv6Addr>().is_err()
    {
        if url
            .port_or_known_default()
            .is_none_or(|value| value.to_string() != port)
        {
            return false;
        }
        rule = name;
    }
    let rule = unbracket(rule.strip_suffix('.').unwrap_or(rule));
    if let Some(addr) = address(rule) {
        return ip == Some(addr);
    }
    let numeric_pattern = rule.contains('*') && address(&rule.replace('*', "0")).is_some();
    if ip.is_some() || numeric_pattern {
        return numeric_pattern && matches!(ip, Some(IpAddr::V4(_))) && wildcard(rule, host, true);
    }
    let rule = rule.to_ascii_lowercase();
    if let Some(domain) = rule.strip_prefix("*.").or_else(|| rule.strip_prefix('.')) {
        return host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'));
    }
    wildcard(&rule, host, false)
}

fn wildcard(pattern: &str, host: &str, numeric: bool) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == host;
    };
    let Some(mut tail) = host.strip_prefix(start) else {
        return false;
    };
    let mut parts = rest.split('*').peekable();
    while let Some(part) = parts.next() {
        // IP wildcards consume at least one digit or dot. Hostname wildcards may match nothing.
        if numeric {
            let Some(rest) = tail.get(1..) else {
                return false;
            };
            tail = rest;
        }
        if parts.peek().is_none() {
            return tail.ends_with(part);
        }
        let Some((_, after)) = tail.split_once(part) else {
            return false;
        };
        tail = after;
    }
    false
}
