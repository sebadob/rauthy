use rauthy_error::Error;
use std::fmt::{Display, Formatter};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum Cidr {
    V4(CidrV4),
    V6(CidrV6),
}

impl Display for Cidr {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Cidr::V4(v4) => write!(f, "{v4}"),
            Cidr::V6(v6) => write!(f, "{v6}"),
        }
    }
}

impl FromStr for Cidr {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (base, prefix) = match s.rsplit_once('/') {
            Some((_, "")) => return Err(Error::bad_request("Cannot parse CIDR prefix as u8")),
            Some((base, prefix)) => (base, prefix),
            None => (s, ""),
        };

        if let Ok(ip) = Ipv4Addr::from_str(base) {
            let prefix = if prefix.is_empty() {
                32
            } else {
                let p = prefix
                    .parse::<u8>()
                    .map_err(|_| Error::bad_request("Cannot parse CIDR prefix as u8"))?;
                if p > 32 {
                    return Err(Error::bad_request("CIDR prefix for IPv4 cannot be > 32"));
                }
                p
            };

            // A /0 covers the whole family: its mask is 0, which no shift of a
            // full-width literal can express (a plain `<< 32` overflows in debug
            // builds), so it is handled explicitly.
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            let base = u32::from(ip) & mask;

            Ok(Self::V4(CidrV4 { base, mask }))
        } else if let Ok(ip) = Ipv6Addr::from_str(base) {
            let prefix = if prefix.is_empty() {
                128
            } else {
                let p = prefix
                    .parse::<u8>()
                    .map_err(|_| Error::bad_request("Cannot parse CIDR prefix as u8"))?;
                if p > 128 {
                    return Err(Error::bad_request("CIDR prefix for IPv6 cannot be > 128"));
                }
                p
            };

            // A /0 covers the whole family: its mask is 0, which no shift of a
            // full-width literal can express (a plain `<< 128` overflows in debug
            // builds), so it is handled explicitly.
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            let base = u128::from(ip) & mask;

            Ok(Self::V6(CidrV6 { base, mask }))
        } else {
            Err(Error::bad_request("Cannot parse IP Addr for CIDR"))
        }
    }
}

impl Cidr {
    #[inline]
    #[must_use]
    pub fn matches(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(addr) => match self {
                Cidr::V4(cidr) => cidr.matches(addr),
                Cidr::V6(_) => false,
            },
            IpAddr::V6(addr) => match self {
                Cidr::V4(_) => false,
                Cidr::V6(cidr) => cidr.matches(addr),
            },
        }
    }
}

// MUST MATCH the XDP impl
#[derive(Debug, Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(C)]
pub struct CidrV4 {
    base: u32,
    mask: u32,
}

impl Display for CidrV4 {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}/{}",
            Ipv4Addr::from_bits(self.base),
            self.mask.count_ones()
        )
    }
}

impl FromStr for CidrV4 {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (base, prefix) = s.rsplit_once('/').unwrap_or((s, "32"));

        let ip = Ipv4Addr::from_str(base)
            .map_err(|err| Error::bad_request(format!("Cannot IPv4 Addr: {err}")))?;

        let prefix = prefix
            .parse::<u8>()
            .map_err(|_| Error::bad_request("Cannot parse CIDR prefix as u8"))?;
        if prefix > 32 {
            return Err(Error::bad_request("CIDR prefix for IPv4 cannot be > 32"));
        }

        // A /0 covers the whole family: its mask is 0, which no shift of a
        // full-width literal can express (a plain `<< 32` overflows in debug
        // builds), so it is handled explicitly.
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        let base = u32::from(ip) & mask;

        Ok(Self { base, mask })
    }
}

impl CidrV4 {
    #[inline]
    #[must_use]
    pub const fn base(&self) -> u32 {
        self.base
    }

    #[inline]
    #[must_use]
    pub const fn mask(&self) -> u32 {
        self.mask
    }

    #[inline]
    #[must_use]
    pub const fn prefix_len(&self) -> u8 {
        self.mask.count_ones() as u8
    }

    #[inline]
    #[must_use]
    pub fn matches<IP: Into<u32>>(&self, src_ip: IP) -> bool {
        (src_ip.into() & self.mask) == self.base
    }
}

// MUST MATCH the XDP impl
#[derive(Debug, Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(C)]
pub struct CidrV6 {
    base: u128,
    mask: u128,
}

impl Display for CidrV6 {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}/{}",
            Ipv6Addr::from(self.base),
            self.mask.count_ones()
        )
    }
}

impl FromStr for CidrV6 {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (base, prefix) = s.rsplit_once('/').unwrap_or((s, "128"));

        let ip = Ipv6Addr::from_str(base)
            .map_err(|err| Error::bad_request(format!("Cannot IPv6 Addr: {err}")))?;

        let prefix = prefix
            .parse::<u8>()
            .map_err(|_| Error::bad_request("Cannot parse CIDR prefix as u8"))?;
        if prefix > 128 {
            return Err(Error::bad_request("CIDR prefix for IPv6 cannot be > 128"));
        }

        // A /0 covers the whole family: its mask is 0, which no shift of a
        // full-width literal can express (a plain `<< 128` overflows in debug
        // builds), so it is handled explicitly.
        let mask = if prefix == 0 {
            0
        } else {
            u128::MAX << (128 - prefix)
        };
        let base = u128::from(ip) & mask;

        Ok(Self { base, mask })
    }
}

impl CidrV6 {
    #[inline]
    #[must_use]
    pub const fn base(&self) -> u128 {
        self.base
    }

    #[inline]
    #[must_use]
    pub const fn mask(&self) -> u128 {
        self.mask
    }

    #[inline]
    #[must_use]
    pub const fn prefix_len(&self) -> u8 {
        self.mask.count_ones() as u8
    }

    #[inline]
    #[must_use]
    pub fn matches<IP: Into<u128>>(&self, src_ip: IP) -> bool {
        (src_ip.into() & self.mask) == self.base
    }

    // This function only exists here, so we can test the impl from the XDP impl easily.
    // The eBPF validator has issues with the direct comparison and downcasting u128 to u64.
    // To fix this, we need to do all of this very explicitly.
    #[cfg(test)]
    fn matches_split<IP: Into<u128>>(&self, src_ip: IP) -> bool {
        let src_ip = src_ip.into();

        // Use an explicit bitmask for the low 64 bits.
        // This tells the verifier: "We are still working with the original value,
        // just isolated to this range." It prevents the 'loss of info' error.
        let ip_low = (src_ip & 0xffff_ffff_ffff_ffff) as u64;
        let ip_high = (src_ip >> 64) as u64;

        let mask_low = (self.mask & 0xffff_ffff_ffff_ffff) as u64;
        let mask_high = (self.mask >> 64) as u64;

        let base_low = (self.base & 0xffff_ffff_ffff_ffff) as u64;
        let base_high = (self.base >> 64) as u64;

        if (ip_low & mask_low) != base_low {
            return false;
        }
        if (ip_high & mask_high) != base_high {
            return false;
        }
        true
    }
}

/// Fast CIDR membership lookup for a set of ranges: build once, query many.
///
/// Each normalized base is bucketed by prefix length into a sorted, deduped
/// vector, so answering a query costs one binary search per distinct prefix
/// length present in the list. Same strategy as the ext `StaticDropList` (the
/// `sorted_vec` variant of the `cidr_blacklist` bench). Because [`Cidr`] bases
/// are normalized on parse (`base = ip & mask`), bucketing by prefix length is
/// exactly equivalent to a linear pass of [`Cidr::matches`] over the source
/// list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CidrLookup {
    v4: [Vec<u32>; 33],   // index = prefix length; sorted unique bases
    v6: [Vec<u128>; 129], // index = prefix length; sorted unique bases
    present_v4: Vec<u8>,  // distinct v4 prefix lengths, ascending
    present_v6: Vec<u8>,  // distinct v6 prefix lengths, ascending
}

impl Default for CidrLookup {
    fn default() -> Self {
        Self {
            v4: core::array::from_fn(|_| Vec::new()),
            v6: core::array::from_fn(|_| Vec::new()),
            present_v4: Vec::new(),
            present_v6: Vec::new(),
        }
    }
}

impl CidrLookup {
    /// Build a lookup from an iterable of CIDRs. Duplicates and overlapping
    /// ranges are fine; buckets are deduped on (prefix length, base).
    pub fn from_cidrs<I: IntoIterator<Item = Cidr>>(cidrs: I) -> Self {
        let mut cidrs: Vec<Cidr> = cidrs.into_iter().collect();
        cidrs.sort_unstable();
        cidrs.dedup();

        let mut v4: Vec<(u8, u32)> = Vec::new();
        let mut v6: Vec<(u8, u128)> = Vec::new();
        for cidr in cidrs {
            match cidr {
                Cidr::V4(c) => v4.push((c.prefix_len(), c.base())),
                Cidr::V6(c) => v6.push((c.prefix_len(), c.base())),
            }
        }

        let mut lookup = Self::default();
        // Sorting by (prefix length, base) groups each prefix length
        // contiguously and makes identical ranges adjacent; iterating in that
        // order then yields sorted unique buckets plus an ascending `present`
        // list.
        v4.sort_unstable();
        v4.dedup();
        for &(len, base) in &v4 {
            let len = len as usize;
            if lookup.v4[len].is_empty() {
                lookup.present_v4.push(len as u8);
            }
            lookup.v4[len].push(base);
        }
        v6.sort_unstable();
        v6.dedup();
        for &(len, base) in &v6 {
            let len = len as usize;
            if lookup.v6[len].is_empty() {
                lookup.present_v6.push(len as u8);
            }
            lookup.v6[len].push(base);
        }
        lookup
    }

    /// Returns true if `ip` falls inside any of the ranges this lookup was
    /// built from.
    #[inline]
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(addr) => {
                let ip = u32::from(addr);
                for &len in &self.present_v4 {
                    let len = len as usize;
                    if self.v4[len].binary_search(&(ip & v4_mask(len))).is_ok() {
                        return true;
                    }
                }
                false
            }
            IpAddr::V6(addr) => {
                let ip = u128::from(addr);
                for &len in &self.present_v6 {
                    let len = len as usize;
                    if self.v6[len].binary_search(&(ip & v6_mask(len))).is_ok() {
                        return true;
                    }
                }
                false
            }
        }
    }

    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.present_v4.is_empty() && self.present_v6.is_empty()
    }

    /// Total number of distinct (prefix length, base) ranges held.
    #[inline]
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.v4.iter().map(Vec::len).sum::<usize>() + self.v6.iter().map(Vec::len).sum::<usize>()
    }

    /// Iterate over all stored ranges as normalized [`Cidr`]s: IPv4 first, then IPv6, each in
    /// ascending prefix length order.
    pub fn cidrs(&self) -> impl Iterator<Item = Cidr> + '_ {
        let v4 = self.present_v4.iter().flat_map(|len| {
            let len = *len as usize;
            self.v4[len].iter().map(move |base| {
                Cidr::V4(CidrV4 {
                    base: *base,
                    mask: v4_mask(len),
                })
            })
        });
        let v6 = self.present_v6.iter().flat_map(|len| {
            let len = *len as usize;
            self.v6[len].iter().map(move |base| {
                Cidr::V6(CidrV6 {
                    base: *base,
                    mask: v6_mask(len),
                })
            })
        });
        v4.chain(v6)
    }
}

// A /0 (len 0) matches everything of its family: mask 0 maps every address to
// base 0. It cannot be expressed as a shift, since shifting a full-width
// literal by its own width overflows in debug builds.
#[inline]
fn v4_mask(len: usize) -> u32 {
    if len == 0 { 0 } else { u32::MAX << (32 - len) }
}

#[inline]
fn v6_mask(len: usize) -> u128 {
    if len == 0 {
        0
    } else {
        u128::MAX << (128 - len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v4_cidr() {
        let cidr: CidrV4 = "192.168.1.0/24".parse().unwrap();

        let ip = "192.168.1.1".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));
        let ip = "192.168.1.10".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));
        let ip = "192.168.1.200".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));
        let ip = "192.168.1.255".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));

        let ip = "192.168.0.1".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));
        let ip = "192.168.0.255".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));
        let ip = "192.168.2.1".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));
        let ip = "192.168.2.255".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));
        let ip = "192.168.200.200".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));

        let cidr: CidrV4 = "192.168.1.1/32".parse().unwrap();

        let ip = "192.168.1.1".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));
        let ip = "192.168.1.2".parse::<Ipv4Addr>().unwrap();
        assert!(!cidr.matches(ip));

        // check that we actually normalize the base addr properly
        let cidr: CidrV4 = "192.168.1.13/24".parse().unwrap();
        let base = u32::from("192.168.1.0".parse::<Ipv4Addr>().unwrap());
        assert_eq!(cidr.base, base);

        let ip = "192.168.1.1".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));
        let ip = "192.168.1.255".parse::<Ipv4Addr>().unwrap();
        assert!(cidr.matches(ip));

        // the default should just match everything
        let ip = "192.168.1.1".parse::<Ipv4Addr>().unwrap();
        assert!(CidrV4::default().matches(ip));
    }

    #[test]
    fn test_v6_cidr() {
        let cidr: CidrV6 = "2001:db8::/32".parse().unwrap();

        let ip = "2001:db8::1".parse::<Ipv6Addr>().unwrap();
        assert!(cidr.matches(ip));
        assert!(cidr.matches_split(ip));
        let ip = "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"
            .parse::<Ipv6Addr>()
            .unwrap();
        assert!(cidr.matches(ip));
        assert!(cidr.matches_split(ip));

        let ip = "2001:db9::1".parse::<Ipv6Addr>().unwrap();
        assert!(!cidr.matches(ip));
        assert!(!cidr.matches_split(ip));
        let ip = "2002:db8::1".parse::<Ipv6Addr>().unwrap();
        assert!(!cidr.matches(ip));
        assert!(!cidr.matches_split(ip));

        let ip = "2001:db8::1".parse::<Ipv6Addr>().unwrap();
        assert!(CidrV6::default().matches(ip));
        assert!(CidrV6::default().matches_split(ip));
    }

    #[test]
    fn test_cidr_lookup_matches_linear_scan() {
        let cidrs: Vec<Cidr> = [
            // duplicates and overlaps must not break equivalence
            "192.168.1.0/24",
            "192.168.1.0/24",
            "192.168.1.128/25",
            "10.0.0.0/8",
            "10.0.0.0/16",
            "172.16.5.7",      // no prefix -> /32
            "192.168.1.13/24", // non-canonical base, normalizes to 192.168.1.0/24
            "2001:db8::/32",
            "2001:db8::/32",
            "2001:db8:1::/48",
            "::1", // no prefix -> /128
        ]
        .iter()
        .map(|s| s.parse::<Cidr>().unwrap())
        .collect();

        let lookup = CidrLookup::from_cidrs(cidrs.iter().copied());
        assert!(!lookup.is_empty());

        // Randomized sweep (deterministic LCG): every probe must agree with a
        // linear pass over the source list.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..200_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let next = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);

            let ip = IpAddr::V4(Ipv4Addr::from(state as u32));
            assert_eq!(
                lookup.contains(ip),
                cidrs.iter().any(|c| c.matches(ip)),
                "v4 {ip}"
            );

            let ip = IpAddr::V6(Ipv6Addr::from((u128::from(next) << 64) | u128::from(state)));
            assert_eq!(
                lookup.contains(ip),
                cidrs.iter().any(|c| c.matches(ip)),
                "v6 {ip}"
            );
        }

        // Spot checks against the known ranges.
        assert!(lookup.contains("192.168.1.1".parse().unwrap()));
        assert!(lookup.contains("192.168.1.200".parse().unwrap()));
        assert!(!lookup.contains("192.168.2.1".parse().unwrap()));
        assert!(lookup.contains("172.16.5.7".parse().unwrap()));
        assert!(!lookup.contains("172.16.5.8".parse().unwrap()));
        assert!(lookup.contains("10.255.255.255".parse().unwrap()));
        assert!(!lookup.contains("11.0.0.0".parse().unwrap()));
        assert!(lookup.contains("2001:db8::1".parse().unwrap()));
        assert!(lookup.contains("2001:db8:1::99".parse().unwrap()));
        assert!(!lookup.contains("2001:db9::1".parse().unwrap()));
        assert!(lookup.contains("::1".parse().unwrap()));

        // /0 must match everything of its family.
        let lookup = CidrLookup::from_cidrs(
            ["0.0.0.0/0", "::/0"]
                .iter()
                .map(|s| s.parse::<Cidr>().unwrap()),
        );
        assert!(lookup.contains("1.2.3.4".parse().unwrap()));
        assert!(lookup.contains("2001:db8::1".parse().unwrap()));

        // Empty lookup matches nothing.
        let lookup = CidrLookup::default();
        assert!(lookup.is_empty());
        assert!(!lookup.contains("1.2.3.4".parse().unwrap()));
        assert!(!lookup.contains("2001:db8::1".parse().unwrap()));
    }

    /// Malformed CIDR strings must be rejected with an error instead of panicking or silently
    /// matching the wrong range.
    #[test]
    fn cidr_parse_errors() {
        let bad = [
            "192.168.1.0/33",  // prefix beyond the IPv4 width
            "2001:db8::/129",  // prefix beyond the IPv6 width
            "not-an-ip",       // neither family parses
            "",                // empty string
            "192.168.1.0/abc", // non-numeric prefix
            "192.168.1.0/300", // prefix does not even fit a u8
            "/32",             // missing address
            "256.0.0.1/24",    // octet out of range
            "192.168.1.0/",    // empty IPv4 prefix
            "2001:db8::/",     // empty IPv6 prefix
        ];
        for input in bad {
            assert!(
                input.parse::<Cidr>().is_err(),
                "{input:?} must be rejected as a CIDR"
            );
        }
    }

    /// A missing prefix falls back to the full family width, so a bare address is a host route.
    #[test]
    fn cidr_missing_prefix_defaults() {
        let v4: Cidr = "192.168.1.7".parse().unwrap();
        assert!(matches!(v4, Cidr::V4(_)));
        assert!(v4.matches("192.168.1.7".parse().unwrap()));
        assert!(!v4.matches("192.168.1.8".parse().unwrap()));

        let v6: Cidr = "2001:db8::1".parse().unwrap();
        assert!(matches!(v6, Cidr::V6(_)));
        assert!(v6.matches("2001:db8::1".parse().unwrap()));
        assert!(!v6.matches("2001:db8::2".parse().unwrap()));
    }

    /// Families never cross: a V4 CIDR never matches a V6 address and vice versa, even for the
    /// all-ranges /0 entries.
    #[test]
    fn cidr_families_are_strict() {
        let v4_any: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(v4_any.matches("8.8.8.8".parse().unwrap()));
        assert!(!v4_any.matches("::1".parse().unwrap()));
        assert!(!v4_any.matches("::ffff:8.8.8.8".parse().unwrap()));

        let v6_any: Cidr = "::/0".parse().unwrap();
        assert!(v6_any.matches("::1".parse().unwrap()));
        assert!(!v6_any.matches("8.8.8.8".parse().unwrap()));

        // An IPv4-mapped V6 address belongs to the V6 family only.
        let mapped: Cidr = "::ffff:192.168.0.0/112".parse().unwrap();
        assert!(matches!(mapped, Cidr::V6(_)));
        assert!(mapped.matches("::ffff:192.168.0.5".parse().unwrap()));
        assert!(!mapped.matches("192.168.0.5".parse().unwrap()));
    }
}
