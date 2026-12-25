//! IP addresses. Each is kept as a word with the 32 hexadecimal digits of its 16 bytes, so that words are in the order of the
//! addresses. As in Lucene, an IPv4 address is the IPv6 one that stands for it, `::ffff:10.0.0.1`.
use crate::error::{EsError, Res};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Where the IPv4 addresses are among the others.
pub const V4: u128 = 0xffff << 32;

pub fn parse(s: &str) -> Res<u128> {
    // What comes after a % says which network card an address is for.
    let plain = s.split_once('%').map_or(s, |(a, _)| if a.contains(':') { a } else { s });
    match plain.parse::<Ipv4Addr>() { Ok(a) => Some(V4 | u128::from(u32::from(a))), Err(_) => plain.parse::<Ipv6Addr>().ok().map(u128::from) }.ok_or_else(|| EsError::bad(format!("'{s}' is not an IP string literal.")))
}
pub fn show(a: u128) -> String { if a >> 32 == V4 >> 32 { Ipv4Addr::from(a as u32).to_string() } else { v6(a) } }
/// The longest row of zeros left out, and never a part of it as an IPv4 address.
fn v6(a: u128) -> String {
    let parts = Ipv6Addr::from(a).segments();
    let (mut best, mut at) = (0..0, 0);
    while at < 8 { let n = parts[at..].iter().take_while(|p| **p == 0).count(); if n > best.len() && n > 1 { best = at..at + n } at += n.max(1) }
    let hex = |p: &[u16]| p.iter().map(|p| format!("{p:x}")).collect::<Vec<_>>().join(":");
    if best.is_empty() { hex(&parts) } else { format!("{}::{}", hex(&parts[..best.start]), hex(&parts[best.end..])) }
}
pub fn word(a: u128) -> String { format!("{a:032x}") }
pub fn of_word(w: &str) -> u128 { u128::from_str_radix(w, 16).unwrap_or(0) }
/// The address that a word stands for, as text.
pub fn text(w: &str) -> String { show(of_word(w)) }

/// The first and last address of `10.0.0.0/8`.
pub fn network(s: &str) -> Res<(u128, u128)> {
    let (address, bits) = s.split_once('/').filter(|(_, b)| !b.contains('/')).ok_or_else(|| EsError::bad(format!("Expected [ip/prefix] but was [{s}]")))?;
    let a = parse(address)?;
    if a >> 32 == V4 >> 32 && address.contains(':') { return Err(EsError::bad(format!("CIDR notation is not allowed with IPv6-mapped IPv4 address [{address}] as it introduces ambiguity as to whether the prefix length should be interpreted as a v4 prefix length or a v6 prefix length"))) }
    let n: i32 = bits.parse().map_err(|_| EsError::bad(format!("For input string: \"{bits}\"")))?;
    let most = if a >> 32 == V4 >> 32 { 32 } else { 128 };
    if !(0..=most).contains(&n) { return Err(EsError::bad(format!("Illegal prefix length [{n}] in [{s}]. Must be 0-32 for IPv4 ranges, 0-128 for IPv6 ranges"))) }
    let rest = u128::MAX.checked_shr((n + 128 - most) as u32).unwrap_or(0);
    Ok((a & !rest, a | rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        for (s, want) in [("10.0.0.1", "10.0.0.1"), ("::ffff:10.0.0.1", "10.0.0.1"), ("2001:DB8:0:0:1:0:0:1", "2001:db8::1:0:0:1"), ("::1.2.3.4", "::102:304"), ("fe80::1%eth0", "fe80::1"), ("::", "::"), ("1:0:2:0:3:0:4:0", "1:0:2:0:3:0:4:0"), ("1::", "1::")] { assert_eq!(text(&word(parse(s).unwrap())), want, "{s}") }
        for s in ["01.2.3.4", "1.2.3", "", " 1.2.3.4", "1.2.3.4%eth0", "x", "1:2"] { assert!(parse(s).is_err(), "{s}") }
        let net = |s: &str| network(s).map(|(a, b)| (show(a), show(b)));
        assert_eq!(net("192.168.7.9/16").unwrap(), ("192.168.0.0".into(), "192.168.255.255".into()));
        assert_eq!(net("::/0").unwrap(), ("::".into(), "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff".into()));
        assert_eq!(net("2001:db8::1/128").unwrap().0, "2001:db8::1");
        for s in ["10.0.0.0/33", "10.0.0.0", "10.0.0.0/x", "::/129", "10.0.0.0/8/8"] { assert!(network(s).is_err(), "{s}") }
        assert!(word(parse("9.0.0.0").unwrap()) < word(parse("10.0.0.0").unwrap()));
    }
}
