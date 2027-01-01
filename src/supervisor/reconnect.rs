//! Automatic starts can precede DHCP, DNS or the remote server. Recognize
//! transport failures from the client/service.go login path only. Never use
//! a loose substring like "failed" or "timeout" to retry a server rejection.
use crate::diagnostics::Code;
use serde::Serialize;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RetryReason {
    Network,
    Crash,
}

/// Manager-owned network retries start at 2 s. Jitter keeps a large number
/// of profiles from simultaneously retrying against a recovering server.
pub(super) fn network_delay(previous: u32) -> Duration {
    let seconds = (2u64 << previous.min(5)).min(60);
    let jitter = u64::from(rand::random::<u16>()) % (seconds / 4 + 1);
    let extra = if previous == 0 {
        u64::from(rand::random::<u16>()) % 500
    } else {
        0
    };
    Duration::from_millis((seconds - jitter) * 1000 + extra)
}

/// An uninformative "register control error" is also returned by frps when
/// credentials are rejected and detailedErrorsToClient=false. Do not label
/// it as a definite bad password, or allow an endless login loop.
pub(super) fn rejected(message: &str) -> Option<&'static str> {
    let text = message.to_ascii_lowercase();
    if text.ends_with(": register control error") {
        Some(Code::ControlRejected.detail().1)
    } else if ["x509:", "certificate verify failed", "bad certificate"]
        .iter()
        .any(|part| text.contains(part))
    {
        Some(Code::CertificateRejected.detail().1)
    } else if [
        "access is denied",
        "permission denied",
        "forbidden by its access permissions",
        "operation not permitted",
        "访问权限不允许",
        "拒绝访问",
    ]
    .iter()
    .any(|part| text.contains(part))
    {
        Some(Code::PermissionDenied.detail().1)
    } else {
        None
    }
}

pub(super) fn temporary_network_failure(message: &str) -> bool {
    let Some(error) = message.strip_prefix("connect to server error: ") else {
        return false;
    };
    let lower = error.to_ascii_lowercase();
    let error = lower.as_str();
    if matches!(
        error,
        "i/o timeout" | "connection refused" | "network is unreachable" | "no route to host"
    ) {
        return true;
    }
    if ![
        "dial tcp ",
        "dial tcp4 ",
        "dial tcp6 ",
        "dial udp ",
        "dial tcp: lookup ",
        "dial tcp4: lookup ",
        "dial tcp6: lookup ",
        "dial udp: lookup ",
        "lookup ",
        "read tcp ",
        "write tcp ",
        "read udp ",
        "write udp ",
    ]
    .iter()
    .any(|prefix| error.starts_with(prefix))
    {
        return false;
    }
    [
        ": connection refused",
        ": connection timed out",
        ": connection reset by peer",
        ": i/o timeout",
        ": network is unreachable",
        ": network is down",
        ": no route to host",
        ": host is down",
        ": temporary failure in name resolution",
        ": no such host",
        ": server misbehaving",
        ": no such host is known.",
        "the target machine actively refused it.",
        "the connected host has failed to respond.",
        "the network location cannot be reached.",
        "the connected party did not properly respond after a period of time",
        "the socket operation was attempted to an unreachable network.",
        "a socket operation was attempted to an unreachable network.",
        "a socket operation was attempted to an unreachable host.",
        "由于目标计算机积极拒绝，无法连接。",
        "无法访问网络位置。",
        "不知道这样的主机。",
        "连接尝试失败。",
    ]
    .iter()
    .any(|suffix| error.ends_with(suffix))
}
