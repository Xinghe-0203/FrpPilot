use super::{Counters, Identity, Interface};
use std::{
    collections::HashMap,
    mem::{offset_of, size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, NO_ERROR},
    NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
    Networking::WinSock::{AF_INET, AF_INET6},
    System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub(super) fn interfaces() -> Vec<Interface> {
    let mut table = ptr::null_mut();
    // SAFETY: GetIfTable2 allocates the variable-length table and initializes
    // NumEntries records. Copy the returned values before freeing the table.
    unsafe {
        if GetIfTable2(&mut table) != NO_ERROR || table.is_null() {
            return Vec::new();
        }
        let rows = std::slice::from_raw_parts(
            ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        );
        let interfaces = rows
            .iter()
            // Suppress NDIS filter modules that mirror another NIC's counters.
            .filter(|row| {
                row.Type != IF_TYPE_SOFTWARE_LOOPBACK
                    && row.InterfaceAndOperStatusFlags._bitfield & 2 == 0
            })
            .map(|row| {
                let end = row
                    .Alias
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(row.Alias.len());
                Interface {
                    id: format!("win-{:x}", row.InterfaceLuid.Value),
                    name: if end > 0 {
                        String::from_utf16_lossy(&row.Alias[..end])
                    } else {
                        format!("#{}", row.InterfaceIndex)
                    },
                    received_bytes: row.InOctets,
                    sent_bytes: row.OutOctets,
                    up: row.OperStatus == IfOperStatusUp,
                }
            })
            .collect();
        FreeMibTable(table.cast());
        interfaces
    }
}

fn process(pid: u32) -> Option<Counters> {
    // SAFETY: query-only handle is closed on return. No process memory,
    // command lines, or application I/O counters are read.
    unsafe {
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut memory: PROCESS_MEMORY_COUNTERS = zeroed();
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let memory_bytes = (K32GetProcessMemoryInfo(handle.as_raw_handle(), &mut memory, size)
            != 0)
            .then_some(memory.WorkingSetSize as u64);
        let [mut created, mut ended, mut kernel, mut user]: [FILETIME; 4] = zeroed();
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let cpu_time = if GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut ended,
            &mut kernel,
            &mut user,
        ) != 0
        {
            ticks(kernel)
                .checked_add(ticks(user))
                .and_then(|v| v.checked_mul(100))
                .map(Duration::from_nanos)
        } else {
            None
        };
        Some(Counters {
            tcp_connections: Some(0),
            memory_bytes,
            cpu_time,
        })
    }
}

fn count_tcp(family: u16, selected: &mut HashMap<u32, Counters>) -> Option<()> {
    // Both native table layouts have 32-bit alignment. Use their field offsets
    // so padding, endpoint lengths and state-column ordering are respected.
    let (start, stride, state, owner) = if family == AF_INET {
        (
            offset_of!(MIB_TCPTABLE_OWNER_PID, table),
            size_of::<MIB_TCPROW_OWNER_PID>(),
            offset_of!(MIB_TCPROW_OWNER_PID, dwState),
            offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid),
        )
    } else {
        (
            offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            size_of::<MIB_TCP6ROW_OWNER_PID>(),
            offset_of!(MIB_TCP6ROW_OWNER_PID, dwState),
            offset_of!(MIB_TCP6ROW_OWNER_PID, dwOwningPid),
        )
    };
    let mut bytes: u32 = 16 * 1024;
    for _ in 0..3 {
        if !(4..=16 * 1024 * 1024).contains(&bytes) {
            return None;
        }
        let mut words = vec![0u32; bytes.div_ceil(4) as usize];
        // SAFETY: the aligned, initialized buffer holds at least 'bytes' bytes.
        let result = unsafe {
            GetExtendedTcpTable(
                words.as_mut_ptr().cast(),
                &mut bytes,
                0,
                family.into(),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != NO_ERROR {
            return None;
        }
        let count = words[0] as usize;
        let rows = words.get(start / 4..)?.chunks_exact(stride / 4);
        if rows.len() < count {
            return None;
        }
        for row in rows.take(count) {
            if row[state / 4] == MIB_TCP_STATE_ESTAB as u32
                && let Some(counters) = selected.get_mut(&row[owner / 4])
            {
                *counters.tcp_connections.as_mut()? += 1;
            }
        }
        return Some(());
    }
    None
}

pub(super) fn processes(running: &HashMap<u32, Identity>) -> HashMap<u32, Counters> {
    let mut selected: HashMap<_, _> = running
        .keys()
        .filter_map(|&pid| process(pid).map(|value| (pid, value)))
        .collect();
    if !selected.is_empty()
        && (count_tcp(AF_INET, &mut selected).is_none()
            || count_tcp(AF_INET6, &mut selected).is_none())
    {
        for p in selected.values_mut() {
            p.tcp_connections = None;
        }
    }
    selected
}
