//! This computer's network adapters, and which local network it is on.

use std::net::{IpAddr, Ipv4Addr};

/// An address of this computer, with its adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub ip: IpAddr,
    /// Real Ethernet or Wi-Fi hardware with a router behind it, by what the
    /// system says it is. False for VPNs, virtual machines, containers and a
    /// hotspot that this computer opened.
    pub local: bool,
}

/// Every address of this computer.
pub fn adapters() -> Vec<Adapter> {
    let real = os::real();
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.into_iter()
        .map(|i| {
            let ip = i.ip();
            Adapter {
                local: matches!(ip, IpAddr::V4(a) if real.iter().any(|r| r.ips.contains(&a))),
                name: i.name,
                ip,
            }
        })
        .collect()
}

/// What tells the local network of this address from others that hand out the
/// same one: its router's address and hardware address. `None` when that can't
/// be read. May ask the router, so it can take a few seconds.
pub fn network_id(ip: Ipv4Addr) -> Option<String> {
    let all = os::real();
    let r = all.iter().find(|r| r.ips.contains(&ip))?;
    let mac = os::hardware_address(r)?;
    (mac.iter().any(|b| *b != 0)).then(|| {
        let mac: Vec<_> = mac.iter().map(|b| format!("{b:02x}")).collect();
        format!("{} {}", r.router, mac.join(":"))
    })
}

/// A real adapter that has a router.
struct Real {
    ips: Vec<Ipv4Addr>,
    router: Ipv4Addr,
    #[cfg(windows)]
    index: u32,
    #[cfg(unix)]
    name: String,
}

/// `2:4:5e:10:20:30`, also without the zeros, as a Mac writes it.
#[cfg(any(unix, test))]
fn mac(s: &str) -> Option<Vec<u8>> {
    let all: Option<Vec<u8>> = s
        .split(':')
        .map(|p| u8::from_str_radix(p, 16).ok())
        .collect();
    all.filter(|m| m.len() == 6)
}

#[cfg(unix)]
fn ips_of(name: &str) -> Vec<Ipv4Addr> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.iter()
        .filter(|i| i.name == name)
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) => Some(a),
            IpAddr::V6(_) => None,
        })
        .collect()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod os {
    use std::net::Ipv4Addr;

    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIfEntry2, GetIpNetEntry2,
        IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2, MIB_IPNET_ROW2, ResolveIpNetEntry2,
    };
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, NlnsReachable, SOCKADDR_IN, SOCKET_ADDRESS,
    };

    use super::Real;

    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    /// The first flag of `InterfaceAndOperStatusFlags`.
    const HARDWARE: u8 = 1;

    fn v4(a: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
        let p = a.lpSockaddr;
        // SAFETY: the system filled the list this is from; `p` is null or a
        // socket address of the family it names.
        unsafe {
            if p.is_null() || (*p).sa_family != AF_INET {
                return None;
            }
            let raw = (*p.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr;
            Some(Ipv4Addr::from(raw.to_ne_bytes()))
        }
    }

    fn is_hardware(index: u32) -> bool {
        // SAFETY: a plain structure for which all zeros is valid; the call
        // reads the index and fills the rest.
        unsafe {
            let mut row: MIB_IF_ROW2 = std::mem::zeroed();
            row.InterfaceIndex = index;
            GetIfEntry2(&mut row) == 0 && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE != 0
        }
    }

    pub fn real() -> Vec<Real> {
        let flags = GAA_FLAG_INCLUDE_GATEWAYS
            | GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 32 * 1024u32;
        // It can grow between two calls.
        for _ in 0..4 {
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            // SAFETY: `buf` is at least `size` bytes and aligned for it.
            let e = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_INET),
                    flags,
                    std::ptr::null(),
                    first,
                    &mut size,
                )
            };
            match e {
                0 => {}
                // ERROR_BUFFER_OVERFLOW: `size` is what it takes now.
                111 => continue,
                _ => return Vec::new(),
            }
            let mut out = Vec::new();
            let mut at: *const IP_ADAPTER_ADDRESSES_LH = first;
            // SAFETY: the lists end with null and live in `buf`.
            unsafe {
                while let Some(a) = at.as_ref() {
                    at = a.Next;
                    let index = a.Anonymous1.Anonymous.IfIndex;
                    if !matches!(a.IfType, ETHERNET | WIFI) || !is_hardware(index) {
                        continue;
                    }
                    let mut ips = Vec::new();
                    let mut u = a.FirstUnicastAddress;
                    while let Some(x) = u.as_ref() {
                        ips.extend(v4(&x.Address));
                        u = x.Next;
                    }
                    let mut router = None;
                    let mut g = a.FirstGatewayAddress;
                    while let Some(x) = g.as_ref() {
                        router = router.or(v4(&x.Address));
                        g = x.Next;
                    }
                    if let Some(router) = router {
                        out.push(Real { ips, router, index });
                    }
                }
            }
            return out;
        }
        Vec::new()
    }

    pub fn hardware_address(r: &Real) -> Option<Vec<u8>> {
        // SAFETY: as above; the calls read the address and the index, and
        // fill the rest.
        unsafe {
            let mut row: MIB_IPNET_ROW2 = std::mem::zeroed();
            row.InterfaceIndex = r.index;
            row.Address.Ipv4.sin_family = AF_INET;
            row.Address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(r.router.octets());
            // What is remembered counts only while it was confirmed just now.
            if (GetIpNetEntry2(&mut row) != 0 || row.State != NlnsReachable)
                && ResolveIpNetEntry2(&mut row, std::ptr::null()) != 0
            {
                return None;
            }
            let n = row.PhysicalAddressLength as usize;
            row.PhysicalAddress.get(..n).map(<[u8]>::to_vec)
        }
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::net::UdpSocket;
    use std::path::Path;
    use std::time::Duration;

    use super::{Real, arp_table, ips_of, routers};

    pub fn real() -> Vec<Real> {
        let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        routers(&routes)
            .into_iter()
            .filter(|(name, _)| {
                let at = Path::new("/sys/class/net").join(name);
                let kind = std::fs::read_to_string(at.join("type")).unwrap_or_default();
                // Hardware has a device behind it; 1 is Ethernet and Wi-Fi.
                at.join("device").exists() && kind.trim() == "1"
            })
            .map(|(name, router)| Real {
                ips: ips_of(&name),
                router,
                name,
            })
            .collect()
    }

    pub fn hardware_address(r: &Real) -> Option<Vec<u8>> {
        for i in 0..5 {
            let table = std::fs::read_to_string("/proc/net/arp").ok()?;
            if let Some(m) = arp_table(&table, r.router, &r.name) {
                return Some(m);
            }
            if i == 0 {
                // Sending anything makes the system look for the router.
                let s = UdpSocket::bind((*r.ips.first()?, 0)).ok()?;
                let _ = s.send_to(&[0], (r.router, 9));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        None
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{Real, after, hardware_ports, ips_of, mac};

    fn said(program: &str, args: &[&str]) -> String {
        let mut c = Command::new(program);
        let out = c.args(args).stdin(Stdio::null()).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    /// The names of the real adapters. They are asked for every second while
    /// the settings are open, and seldom change.
    fn ports() -> Vec<String> {
        static LAST: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, p)) = &*last
            && at.elapsed() < Duration::from_secs(30)
        {
            return p.clone();
        }
        let p = hardware_ports(&said("/usr/sbin/networksetup", &["-listallhardwareports"]));
        *last = Some((Instant::now(), p.clone()));
        p
    }

    pub fn real() -> Vec<Real> {
        ports()
            .into_iter()
            .filter_map(|name| {
                let ips = ips_of(&name);
                if ips.is_empty() {
                    return None;
                }
                let route = said("/sbin/route", &["-n", "get", "-ifscope", &name, "default"]);
                let router = after(&route, "gateway:")?.parse().ok()?;
                Some(Real { ips, router, name })
            })
            .collect()
    }

    pub fn hardware_address(r: &Real) -> Option<Vec<u8>> {
        let t = said(
            "/usr/sbin/arp",
            &["-n", "-i", &r.name, &r.router.to_string()],
        );
        mac(after(&t, " at ")?)
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod os {
    use super::Real;

    pub fn real() -> Vec<Real> {
        Vec::new()
    }

    pub fn hardware_address(_: &Real) -> Option<Vec<u8>> {
        None
    }
}

/// The word that comes after `what`.
#[cfg(any(target_os = "macos", test))]
fn after<'a>(text: &'a str, what: &str) -> Option<&'a str> {
    text.split_once(what)?.1.split_whitespace().next()
}

/// The Ethernet and Wi-Fi ports in what `networksetup` lists. A phone on a
/// cable and bridges are ports of other kinds.
#[cfg(any(target_os = "macos", test))]
fn hardware_ports(list: &str) -> Vec<String> {
    list.split("Hardware Port: ")
        .skip(1)
        .filter(|p| {
            let kind = p.lines().next().unwrap_or("");
            ["Wi-Fi", "Ethernet", "LAN"]
                .iter()
                .any(|k| kind.contains(k))
        })
        .filter_map(|p| after(p, "Device:").map(str::to_string))
        .collect()
}

/// The adapters with a default route in `/proc/net/route`, and its router.
#[cfg(any(target_os = "linux", test))]
fn routers(table: &str) -> Vec<(String, Ipv4Addr)> {
    let mut out: Vec<(String, Ipv4Addr)> = Vec::new();
    for l in table.lines().skip(1) {
        let f: Vec<_> = l.split_whitespace().collect();
        let [name, "00000000", router, ..] = f[..] else {
            continue;
        };
        let Ok(raw) = u32::from_str_radix(router, 16) else {
            continue;
        };
        if raw != 0 && !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), Ipv4Addr::from(raw.to_ne_bytes())));
        }
    }
    out
}

/// The hardware address of `ip` in `/proc/net/arp`.
#[cfg(any(target_os = "linux", test))]
fn arp_table(table: &str, ip: Ipv4Addr, name: &str) -> Option<Vec<u8>> {
    let ip = ip.to_string();
    table.lines().find_map(|l| {
        let f: Vec<_> = l.split_whitespace().collect();
        let [a, _, flags, m, _, n] = f[..] else {
            return None;
        };
        let known = u32::from_str_radix(flags.trim_start_matches("0x"), 16).ok()? & 2 != 0;
        (a == ip && n == name && known).then(|| mac(m)).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_addresses_and_loopback_is_not_a_local_network() {
        let all = adapters();
        let here = all.iter().find(|a| a.ip.is_loopback()).unwrap();
        assert!(!here.local);
        assert!(all.iter().filter(|a| a.local).all(|a| a.ip.is_ipv4()));
        assert_eq!(network_id(Ipv4Addr::LOCALHOST), None);
    }

    #[test]
    fn reads_what_linux_says() {
        let route = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     wg0\t00000A0A\t00000000\t0001\t0\t0\t0\t00FFFFFF\n\
                     eth2\t00000000\t0164A8C0\t0003\t0\t0\t25\t00000000\n\
                     tun0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\n";
        let got = routers(route);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "eth2");
        #[cfg(target_endian = "little")]
        assert_eq!(got[0].1, Ipv4Addr::new(192, 168, 100, 1));

        let arp = "IP address       HW type     Flags       HW address            Mask     Device\n\
                   192.168.100.1    0x1         0x2         02:00:5e:10:20:30     *        eth2\n\
                   192.168.100.9    0x1         0x0         00:00:00:00:00:00     *        eth2\n";
        let ip = |n| Ipv4Addr::new(192, 168, 100, n);
        let m = vec![0x02, 0x00, 0x5e, 0x10, 0x20, 0x30];
        assert_eq!(arp_table(arp, ip(1), "eth2"), Some(m));
        assert_eq!(arp_table(arp, ip(1), "eth0"), None);
        assert_eq!(arp_table(arp, ip(9), "eth2"), None, "not answered yet");
    }

    #[test]
    fn reads_what_a_mac_says() {
        let list = "\nHardware Port: Ethernet Adapter (en4)\nDevice: en4\nEthernet Address: a\n\n\
                    Hardware Port: Wi-Fi\nDevice: en0\nEthernet Address: b\n\n\
                    Hardware Port: iPhone USB\nDevice: en7\nEthernet Address: c\n\n\
                    Hardware Port: Thunderbolt Bridge\nDevice: bridge0\nEthernet Address: d\n";
        assert_eq!(hardware_ports(list), ["en4", "en0"]);
        let route = "   route to: default\n    gateway: 192.168.1.1\n  interface: en0\n";
        assert_eq!(after(route, "gateway:"), Some("192.168.1.1"));
        let arp = "? (192.168.1.1) at 2:4:5e:10:20:30 on en0 ifscope [ethernet]";
        let m = vec![0x02, 0x04, 0x5e, 0x10, 0x20, 0x30];
        assert_eq!(mac(after(arp, " at ").unwrap()), Some(m));
        assert_eq!(mac("(incomplete)"), None);
    }
}
