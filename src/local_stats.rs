//! Local counters only. Network byte counters are per interface, never attributed
//! to a tunnel. Process samples are scoped to the supervisor's current children.
//! No forwarding hooks, remote requests or elevated privileges are required.
use crate::supervisor::Supervisor;
use anyhow::{Result, anyhow};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[cfg(target_os = "linux")]
#[path = "local_stats/linux.rs"]
mod platform;
// Run the Linux procfs input fixtures on the Windows builders as well.
#[cfg(all(test, not(target_os = "linux")))]
#[path = "local_stats/linux.rs"]
mod linux_fixtures;
#[cfg(windows)]
#[path = "local_stats/windows.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::*;
    pub(super) fn interfaces() -> Vec<Interface> {
        Vec::new()
    }
    pub(super) fn processes(_: &HashMap<u32, Identity>) -> HashMap<u32, Counters> {
        HashMap::new()
    }
}

#[derive(Clone, Serialize)]
struct Interface {
    id: String,
    name: String,
    received_bytes: u64,
    sent_bytes: u64,
    up: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct Identity {
    profile_id: String,
    pid: u32,
    started_at: u64,
}

#[derive(Default, Clone, Serialize)]
struct Counters {
    tcp_connections: Option<usize>,
    memory_bytes: Option<u64>,
    #[serde(skip)]
    cpu_time: Option<Duration>,
}

#[derive(Clone, Serialize)]
struct Profile {
    #[serde(flatten)]
    process: Identity,
    #[serde(flatten)]
    counters: Counters,
    cpu_percent: Option<f64>,
}

#[derive(Clone, Serialize)]
pub struct Snapshot {
    sampled_at: u64,
    interfaces: Vec<Interface>,
    profiles: Vec<Profile>,
}

async fn active(supervisor: &Supervisor) -> HashMap<u32, Identity> {
    supervisor
        .statuses()
        .await
        .into_iter()
        .filter(|s| s.state == "running")
        .filter_map(|s| {
            let pid = s.pid?;
            Some((
                pid,
                Identity {
                    profile_id: s.profile_id,
                    pid,
                    started_at: s.started_at?,
                },
            ))
        })
        .collect()
}

fn cpu_percent(
    previous: &Profile,
    current: &Profile,
    interval: Duration,
    cores: usize,
) -> Option<f64> {
    if previous.process != current.process
        || interval.is_zero()
        || interval > Duration::from_secs(120)
        || cores == 0
    {
        return None;
    }
    let used = current
        .counters
        .cpu_time?
        .checked_sub(previous.counters.cpu_time?)?;
    Some((100.0 * used.as_secs_f64() / interval.as_secs_f64() / cores as f64).min(100.0))
}

/// Concurrent sessions share one bounded-rate read. PID/start changes invalidate
/// the cached result immediately. Only the most recent snapshot is kept.
#[derive(Default, Clone)]
pub struct Monitor(Arc<Mutex<Option<(Instant, Snapshot)>>>);

impl Monitor {
    pub async fn sample(&self, supervisor: &Supervisor) -> Result<Snapshot> {
        let cache = self.0.clone().lock_owned().await;
        let running = active(supervisor).await;
        if let Some((at, snapshot)) = &*cache
            && at.elapsed() < Duration::from_secs(1)
            && snapshot.profiles.len() == running.len()
            && snapshot
                .profiles
                .iter()
                .all(|p| running.get(&p.process.pid) == Some(&p.process))
        {
            return Ok(snapshot.clone());
        }
        // Move the guard into the blocking task so even a cancelled HTTP request
        // can't start additional concurrent scans of the system TCP table.
        let (mut cache, at, mut snapshot, cores) = tokio::task::spawn_blocking(move || {
            let mut interfaces = platform::interfaces();
            let at = Instant::now();
            let sampled_at = crate::now();
            interfaces.sort_by(|a, b| b.up.cmp(&a.up).then(a.name.cmp(&b.name)));
            let mut counters = platform::processes(&running);
            let mut profiles: Vec<_> = running
                .into_values()
                .map(|process| Profile {
                    counters: counters.remove(&process.pid).unwrap_or_default(),
                    process,
                    cpu_percent: None,
                })
                .collect();
            profiles.sort_by(|a, b| a.process.profile_id.cmp(&b.process.profile_id));
            let cores = std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(0);
            (
                cache,
                at,
                Snapshot {
                    sampled_at,
                    interfaces,
                    profiles,
                },
                cores,
            )
        })
        .await
        .map_err(|_| anyhow!("Local statistics unavailable"))?;

        // Discard rows for children stopped or replaced during the read.
        let current = active(supervisor).await;
        snapshot
            .profiles
            .retain(|p| current.get(&p.process.pid) == Some(&p.process));
        if let Some((then, prior)) = &*cache {
            let prior: HashMap<_, _> = prior.profiles.iter().map(|p| (p.process.pid, p)).collect();
            for row in &mut snapshot.profiles {
                if let Some(previous) = prior.get(&row.process.pid) {
                    row.cpu_percent = cpu_percent(previous, row, at.duration_since(*then), cores);
                }
            }
        }
        *cache = Some((at, snapshot.clone()));
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_is_normalized_and_resets_on_process_or_counter_changes() {
        let previous = Profile {
            process: Identity {
                profile_id: "a".into(),
                pid: 21,
                started_at: 1000,
            },
            counters: Counters {
                cpu_time: Some(Duration::from_secs(2)),
                ..Counters::default()
            },
            cpu_percent: None,
        };
        let mut current = previous.clone();
        current.counters.cpu_time = Some(Duration::from_secs(3));
        let sample = |p: &Profile| cpu_percent(&previous, p, Duration::from_secs(2), 4);
        assert_eq!(sample(&current), Some(12.5));
        assert_eq!(sample(&previous), Some(0.0));
        assert_eq!(
            cpu_percent(&previous, &current, Duration::from_secs(121), 4),
            None
        );
        current.process.started_at += 1;
        assert_eq!(sample(&current), None);
        current.process = previous.process.clone();
        current.counters.cpu_time = Some(Duration::from_secs(1));
        assert_eq!(sample(&current), None);
        current.counters.cpu_time = None;
        assert_eq!(sample(&current), None);
        let json = serde_json::to_value(current).unwrap();
        assert!(json.get("cpu_time").is_none());
        assert!(json["tcp_connections"].is_null());
        assert_eq!(json["profile_id"], "a");
    }

    #[test]
    #[cfg(any(target_os = "linux", windows))]
    fn tracks_only_selected_process_with_real_established_loopback_tcp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let pid = std::process::id();
        let selected = HashMap::from([(
            pid,
            Identity {
                profile_id: "fixture".into(),
                pid,
                started_at: 0,
            },
        )]);
        let counters = platform::processes(&selected);
        assert_eq!(counters.len(), 1);
        let process = &counters[&pid];
        assert!(process.tcp_connections.is_some_and(|count| count >= 2));
        assert!(process.memory_bytes.is_some_and(|bytes| bytes > 0));
        assert!(process.cpu_time.is_some());
        assert!(platform::processes(&HashMap::new()).is_empty());
    }
}
