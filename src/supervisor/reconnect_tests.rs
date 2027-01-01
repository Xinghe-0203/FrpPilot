use super::*;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;
use uuid::Uuid;

fn running(automatic: bool, login_fail_exit: bool) -> Entry {
    let e = Entry::new("fixture");
    {
        let mut r = e.lock();
        r.status.state = "running".into();
        r.status.login_fail_exit = login_fail_exit;
        r.status.network_retry_enabled = automatic;
    }
    e
}

fn emit(e: &Entry, message: &str) {
    let line = format!("2026-12-30 00:00:00 [W] [client/service.go:380] {message}");
    record_line(
        e,
        0,
        &config::Redactor::Empty,
        "info",
        line.as_bytes(),
        false,
    );
}

#[test]
fn offline_retry_needs_a_verified_source_and_matching_exit() {
    for error in [
        "dial tcp 127.0.0.1:7000: connect: connection refused",
        "dial tcp 127.0.0.1:7000: connectex: No connection could be made because the target machine actively refused it.",
        "dial tcp [::1]:7000: connectex: 由于目标计算机积极拒绝，无法连接。",
        "dial tcp: lookup server.test on 127.0.0.1:53: no such host",
        "read tcp 127.0.0.1:50501->127.0.0.1:7000: i/o timeout",
        "dial tcp 127.0.0.1:7000: connect: network is unreachable",
    ] {
        let error = format!("connect to server error: {error}");
        let e = running(true, true);
        let forged = format!("[client/proxy.go:14] [client/service.go:380] {error}");
        record_line(
            &e,
            0,
            &config::Redactor::Empty,
            "info",
            forged.as_bytes(),
            false,
        );
        assert!(!e.lock().network_retry_on_exit(Some(1)));
        emit(&e, &error);
        assert!(e.lock().network_retry_on_exit(Some(1)), "{error}");
        for code in [Some(0), Some(7), None] {
            assert!(!e.lock().network_retry_on_exit(code));
        }
        e.lock().status.state = "stopping".into();
        assert!(!e.lock().network_retry_on_exit(Some(1)));
        let manual = running(false, true);
        emit(&manual, &error);
        assert!(!manual.lock().network_retry_on_exit(Some(1)));
    }
}

#[test]
fn transient_network_can_outlast_initial_retry_budget_but_rejections_win() {
    let e = running(true, false);
    for _ in 0..(MAX_INITIAL_ATTEMPTS + 20) {
        emit(&e, "try to connect to server...");
        emit(
            &e,
            "connect to server error: dial tcp 127.0.0.1:7000: connect: connection refused",
        );
        assert!(
            !e.lock().network_retry_on_exit(Some(1)),
            "frpc owns this retry"
        );
        assert!(e.lock().fatal_connection_error.is_none());
    }
    assert_eq!(e.status().network_retries, MAX_INITIAL_ATTEMPTS + 20);
    assert_eq!(e.status().crash_restarts, 0);
    emit(&e, "connect to server error: unknown server error");
    assert!(e.lock().fatal_connection_error.is_some());
    for error in [
        "register control error",
        "token in login doesn't match token from configuration",
        "tls: failed to verify certificate: x509: certificate has expired",
        "dial tcp 127.0.0.1:7000: connect: permission denied",
        "oauth2: 401 Unauthorized",
    ] {
        for login_fail_exit in [true, false] {
            let e = running(true, login_fail_exit);
            emit(&e, "connect to server error: connection refused");
            emit(&e, &format!("connect to server error: {error}"));
            assert!(e.lock().fatal_connection_error.is_some(), "{error}");
            let reason = e.lock().fatal_connection_error.clone().unwrap();
            let code = crate::diagnostics::Code::failure(&reason).expect("persistent failure hint");
            assert_eq!(code.detail().0, "error");
            assert!(!e.lock().network_retry_on_exit(Some(1)));
            assert!(!e.lock().can_recover(true));
            assert_eq!(e.status().connection_state, "failed");
        }
    }
    let e = running(true, true);
    emit(&e, "connect to server error: connection refused");
    emit(
        &e,
        "connect to server error: remote client rejected: connection refused",
    );
    assert!(!e.lock().network_retry_on_exit(Some(1)));
}

#[test]
fn bounded_network_delay_does_not_overflow_on_long_outages() {
    for (attempt, min, max) in [
        (0, 2, 2),
        (1, 3, 4),
        (4, 24, 32),
        (5, 45, 60),
        (u32::MAX, 45, 60),
    ] {
        assert!((min..=max).contains(&reconnect::network_delay(attempt).as_secs()));
    }
}

async fn wait_for(
    s: &Supervisor,
    predicate: impl Fn(&RuntimeStatus) -> bool,
) -> Result<RuntimeStatus> {
    timeout(Duration::from_secs(30), async {
        loop {
            if let Some(r) = s.statuses().await.into_iter().find(&predicate) {
                return r;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("automatic FRP connection transition timed out")
}

/// Run with verified FRP_TEST_CLIENT and FRP_TEST_SERVER only. The launch
/// integrity check requires an owner-only copy just like a managed core.
#[tokio::test]
#[ignore = "requires locally verified official FRP client and server binaries"]
async fn real_automatic_boot_recovers_forwards_and_honors_stop() -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let d = tempfile::tempdir()?;
    let frpc = d
        .path()
        .join("bin")
        .join(format!("frpc{}", std::env::consts::EXE_SUFFIX));
    store::write_private_atomic(&frpc, &std::fs::read(std::env::var("FRP_TEST_CLIENT")?)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&frpc, std::fs::Permissions::from_mode(0o700))?;
    }
    let frps = PathBuf::from(std::env::var("FRP_TEST_SERVER")?);
    let reserve = TcpListener::bind(("127.0.0.1", 0)).await?;
    let server_port = reserve.local_addr()?.port();
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await?;
    let remote = proxy.local_addr()?;
    let local = TcpListener::bind(("127.0.0.1", 0)).await?;
    let local_port = local.local_addr()?.port();
    let token = Uuid::new_v4().to_string();
    let config = d.path().join("frps.toml");
    std::fs::write(
        &config,
        format!(
            "bindAddr='127.0.0.1'\nbindPort={server_port}\nproxyBindAddr='127.0.0.1'\nauth.token='{token}'\ndetailedErrorsToClient=false\n"
        ),
    )?;
    let s = Supervisor::new(d.path().join("manager"));
    let mut p = Profile {
        id: Uuid::new_v4().to_string(),
        name: "automatic-loopback".into(),
        enabled: true,
        auto_start: true,
        version: "latest".into(),
        config_toml: format!(
            "serverAddr='127.0.0.1'\nserverPort={server_port}\nauth.token='{token}'\n[[proxies]]\nname='echo'\ntype='tcp'\nlocalIP='127.0.0.1'\nlocalPort={local_port}\nremotePort={}\n",
            remote.port()
        ),
    };
    let runtime = s.root.join("runtime").join(&p.id).join("frpc.toml");
    drop(reserve);
    let waiting = |r: &RuntimeStatus| r.retry_reason == Some(RetryReason::Network);
    s.start_automatic(&p, &frpc).await?;
    let first = wait_for(&s, waiting).await?;
    assert!(first.network_retry_enabled && first.login_fail_exit);
    assert_eq!(first.network_retries, 1);
    assert!(first.pid.is_none() && first.next_retry_at.is_some());
    assert!(s.start(&p, &frpc).await.is_err());
    let stopped = s.stop(&p.id).await?;
    assert!(stopped.retry_reason.is_none() && stopped.next_retry_at.is_none());
    assert!(!runtime.exists());

    // A foreground restart overrides the previous automatic intent.
    s.start_automatic(&p, &frpc).await?;
    wait_for(&s, waiting).await?;
    s.restart(&p, &frpc).await?;
    let failed = wait_for(&s, |r| r.state == "error").await?;
    assert!(!failed.network_retry_enabled && failed.pid.is_none());
    assert_eq!(failed.network_retries, 0);

    let original = p.config_toml.clone();
    p.config_toml = format!("loginFailExit=true\n{original}");
    s.start_automatic(&p, &frpc).await?;
    let opted_out = wait_for(&s, |r| r.state == "error").await?;
    assert!(!opted_out.network_retry_enabled && opted_out.network_retries == 0);
    p.config_toml = original;
    s.start_automatic(&p, &frpc).await?;
    wait_for(&s, waiting).await?;
    store::write_private_atomic(&runtime, b"serverAddr='127.0.0.1'\n")?;
    let tampered = wait_for(&s, |r| r.state == "error").await?;
    assert!(tampered.last_error.unwrap().contains("integrity"));
    assert!(tampered.retry_reason.is_none() && tampered.pid.is_none());

    s.start_automatic(&p, &frpc).await?;
    wait_for(&s, |r| waiting(r) && r.network_retries >= 2).await?;
    drop(proxy);
    let mut server = command(&frps, d.path())
        .arg("-c")
        .arg(&config)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let _guard = attach_process_guard(&server)?;
    let online = wait_for(&s, |r| r.process_ready).await?;
    assert!(online.retry_reason.is_none() && online.next_retry_at.is_none());
    assert!(online.network_retries >= 2 && online.crash_restarts == 0);
    assert!(online.last_crash_at.is_none() && online.last_error.is_none());
    timeout(Duration::from_secs(10), async {
        let mut client = loop {
            if let Ok(c) = TcpStream::connect(remote).await {
                break c;
            }
            sleep(Duration::from_millis(50)).await;
        };
        client.write_all(b"recovered").await?;
        let (mut backend, _) = local.accept().await?;
        let mut buf = [0u8; 9];
        backend.read_exact(&mut buf).await?;
        assert_eq!(&buf, b"recovered");
        Ok::<_, std::io::Error>(())
    })
    .await??;
    s.stop(&p.id).await?;
    p.config_toml = format!(
        "loginFailExit=false\n{}",
        p.config_toml.replace(&token, "wrong-test-token")
    );
    s.start_automatic(&p, &frpc).await?;
    let rejected = wait_for(&s, |r| r.state == "error").await?;
    assert_eq!(rejected.network_retries, 0);
    assert_eq!(rejected.connect_attempts, 1);
    assert!(rejected.last_error.unwrap().contains("拒绝控制连接"));
    server.kill().await?;
    // Simulate a mass outage saturating every recovery slot. A shutdown
    // received while queued must win, even before stop_all begins.
    p.config_toml = p.config_toml.replace("wrong-test-token", &token);
    p.config_toml = p.config_toml.replacen("loginFailExit=false\n", "", 1);
    let permits = s.recovery.slots.clone().acquire_many_owned(8).await?;
    s.start_automatic(&p, &frpc).await?;
    wait_for(&s, waiting).await?;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(s.statuses().await[0].network_retries, 1);
    s.recovery.shutdown.send_replace(true);
    let stopped = timeout(
        Duration::from_secs(3),
        wait_for(&s, |r| r.state == "stopped"),
    )
    .await??;
    assert!(stopped.pid.is_none() && stopped.retry_reason.is_none());
    drop(permits);
    s.stop_all().await?;
    assert!(!runtime.exists());
    Ok(())
}
