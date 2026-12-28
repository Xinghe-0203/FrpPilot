#[cfg(target_os = "linux")]
use super::Identity;
use super::{Counters, Interface};
#[cfg(target_os = "linux")]
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, ErrorKind},
};
use std::{fs, path::Path, time::Duration};

fn interface(line: &str, sysfs: &Path) -> Option<Interface> {
    let (name, stats) = line.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || name.contains('/') || matches!(name, "lo" | "." | "..") {
        return None;
    }
    let mut fields = stats.split_ascii_whitespace();
    let received_bytes = fields.next()?.parse().ok()?;
    let sent_bytes = fields.nth(7)?.parse().ok()?;
    let path = sysfs.join(name);
    let attribute = |key: &str| fs::read_to_string(path.join(key)).unwrap_or_default();
    // ARPHRD_LOOPBACK also covers renamed loopback devices.
    if attribute("type").trim() == "772" {
        return None;
    }
    let up = match attribute("operstate").trim() {
        "up" => true,
        // Some virtual devices have no carrier detection. Use IFF_UP here.
        "unknown" | "" => {
            u32::from_str_radix(attribute("flags").trim().trim_start_matches("0x"), 16)
                .is_ok_and(|flags| flags & 1 != 0)
        }
        _ => false,
    };
    let index = attribute("ifindex");
    Some(Interface {
        id: format!("linux-{}-{name}", index.trim()),
        name: name.into(),
        received_bytes,
        sent_bytes,
        up,
    })
}

#[cfg(target_os = "linux")]
pub(super) fn interfaces() -> Vec<Interface> {
    fs::read_to_string("/proc/net/dev")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| interface(line, Path::new("/sys/class/net")))
        .collect()
}

fn process(stat: &str, ticks: u64, page_size: u64) -> Option<Counters> {
    // comm can contain spaces and closing parentheses. Field 3 is state.
    let mut fields = stat.rsplit_once(')')?.1.split_ascii_whitespace();
    if matches!(fields.next()?, "X" | "Z") {
        return None;
    }
    let utime: u64 = fields.nth(10)?.parse().ok()?; // fields 14, 15
    let stime: u64 = fields.next()?.parse().ok()?;
    let rss: u64 = fields.nth(8)?.parse().ok()?; // field 24
    Some(Counters {
        tcp_connections: None,
        memory_bytes: rss.checked_mul(page_size),
        cpu_time: Duration::try_from_secs_f64(utime.checked_add(stime)? as f64 / ticks as f64).ok(),
    })
}

#[cfg(target_os = "linux")]
fn established() -> Option<HashSet<u64>> {
    let mut sockets = HashSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if path.ends_with('6') && e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for (index, line) in BufReader::new(file).lines().skip(1).enumerate() {
            // Avoid unbounded scans and never report a partial count as exact.
            if index >= 131072 {
                return None;
            }
            let line = line.ok()?;
            let mut fields = line.split_ascii_whitespace();
            if fields.nth(3)? == "01" {
                // TCP_ESTABLISHED
                let inode = fields.nth(5)?.parse().ok()?;
                sockets.insert(inode);
            }
        }
    }
    Some(sockets)
}

#[cfg(target_os = "linux")]
fn connected(pid: u32, established: &HashSet<u64>) -> Option<usize> {
    let mut unique = HashSet::new();
    for (index, file) in fs::read_dir(format!("/proc/{pid}/fd")).ok()?.enumerate() {
        if index >= 65536 {
            return None;
        }
        let target = match fs::read_link(file.ok()?.path()) {
            Ok(path) => path,
            Err(e) if e.kind() == ErrorKind::NotFound => continue, // closed during scan
            Err(_) => return None,
        };
        if let Some(inode) = target
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse::<u64>().ok())
            && established.contains(&inode)
        {
            unique.insert(inode);
        }
    }
    Some(unique.len())
}

#[cfg(target_os = "linux")]
pub(super) fn processes(running: &HashMap<u32, Identity>) -> HashMap<u32, Counters> {
    if running.is_empty() {
        return HashMap::new();
    }
    // SAFETY: sysconf only queries POSIX runtime constants.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let pages = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ticks <= 0 || pages <= 0 {
        return HashMap::new();
    }
    let sockets = established();
    running
        .keys()
        .filter_map(|&pid| {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let mut stats = process(&stat, ticks as u64, pages as u64)?;
            stats.tcp_connections = sockets.as_ref().and_then(|s| connected(pid, s));
            Some((pid, stats))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_parses_comm_and_uses_runtime_page_size() {
        let stat = "1 (frp)c test) S 4 5 6 7 8 9 10 11 12 13 180 20 16 17 18 19 20 21 22 23 41 25";
        let counters = process(stat, 100, 65536).unwrap();
        assert_eq!(counters.cpu_time, Some(Duration::from_secs(2)));
        assert_eq!(counters.memory_bytes, Some(41 * 65536));
        assert!(process("1 (frpc) S 4", 100, 4096).is_none());
    }

    #[test]
    fn proc_dev_handles_large_counters_loopback_and_carrier() {
        let sys = tempfile::tempdir().unwrap();
        let path = sys.path().join("eth0");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("ifindex"), "7\n").unwrap();
        fs::write(path.join("operstate"), "up\n").unwrap();
        let line = " eth0: 91234567890 2 3 4 5 6 7 8 92345678901 10 11 12 13 14 15 16";
        let nic = interface(line, sys.path()).unwrap();
        assert_eq!(
            (nic.received_bytes, nic.sent_bytes),
            (91234567890, 92345678901)
        );
        assert!(nic.up);
        assert_eq!(nic.id, "linux-7-eth0");
        fs::write(path.join("type"), "772\n").unwrap();
        assert!(interface(line, sys.path()).is_none());
        assert!(interface("eth1: 1 2", sys.path()).is_none());
        assert!(interface(&line.replace("eth0", "lo"), sys.path()).is_none());
    }
}
