use super::*;
use serde_json::json;
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    thread,
};

fn request() -> Request {
    Request::parse(json!({"ticket":"z".repeat(43), "version":"999.0.0"})).unwrap()
}

#[test]
fn never_accept_browser_paths_urls_downgrades_or_previews() {
    let ticket = "t".repeat(43);
    for version in [
        "0.0.1",
        env!("CARGO_PKG_VERSION"),
        "v999.0.0",
        "0999.0.0",
        "999.0",
        "999.0.0.1",
        "999.0.0-rc1",
        "999.0.0+local",
        "999.0.0\n",
    ] {
        assert!(Request::parse(json!({"ticket":ticket,"version":version})).is_err());
    }
    for payload in [
        json!({"ticket":ticket,"version":"999.0.0","url":"https://example.invalid/"}),
        json!({"ticket":ticket,"version":"999.0.0","path":"installer.exe"}),
        json!({"ticket":ticket,"version":"999.0.0","sha256":"0".repeat(64)}),
        json!({"ticket":".".repeat(43),"version":"999.0.0"}),
        json!({"ticket":"t".repeat(44),"version":"999.0.0"}),
    ] {
        assert!(Request::parse(payload).is_err());
    }
    assert!(request()
        .url(&Url::parse("https://example.invalid/").unwrap().origin())
        .is_err());
    assert_eq!(INSTALL_ARGS, "/UPDATE /P /R");
}

#[test]
fn require_exact_native_asset_and_one_matching_server_version() {
    let req = request();
    let mut h = header::HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        "application/octet-stream".parse().unwrap(),
    );
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::CONTENT_LENGTH, "1048576".parse().unwrap());
    h.insert("x-frp-pilot-sha256", "0".repeat(64).parse().unwrap());
    let name = installer_name().unwrap();
    let disposition = |file: &str| {
        format!("attachment; filename=\"{file}\"")
            .parse::<header::HeaderValue>()
            .unwrap()
    };
    h.insert(header::CONTENT_DISPOSITION, disposition(name));
    assert!(req.release(&h).is_none());
    h.insert("x-frp-pilot-version", "999.0.1".parse().unwrap());
    assert!(req.release(&h).is_none());
    h.insert("x-frp-pilot-version", "999.0.0".parse().unwrap());
    assert!(req.release(&h).is_some());
    for candidate in Kind::Installer
        .names()
        .iter()
        .filter(|other| **other != name)
    {
        h.insert(header::CONTENT_DISPOSITION, disposition(candidate));
        assert!(req.release(&h).is_none());
    }
    h.insert(header::CONTENT_DISPOSITION, disposition(name));
    h.append("x-frp-pilot-version", "999.0.0".parse().unwrap());
    assert!(req.release(&h).is_none());
}

// Just enough bytes to exercise PE checks. This is inert test data, never run.
fn fixture() -> Vec<u8> {
    let mut data = vec![0; 128];
    data[0..2].copy_from_slice(b"MZ");
    data[60] = 64;
    data[64..70].copy_from_slice(b"PE\0\0\x4c\x01");
    data[86] = 2;
    data
}

#[test]
fn handoff_refuses_swapped_truncated_linked_and_non_executable_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("service");
    windows_privacy::create_directory(&root).unwrap();
    let path = crate::reserve_download_destination(
        &root,
        Kind::Installer,
        Path::new(installer_name().unwrap()),
    )
    .unwrap();
    let data = fixture();
    let hash = format!("{:x}", Sha256::digest(&data));
    let reject = |size: u64, digest: &str, live: bool| {
        assert!(handoff(
            &root,
            &path,
            size,
            digest,
            || live,
            |_| panic!("untrusted installer")
        )
        .is_err());
    };
    fs::write(&path, b"invalid").unwrap();
    reject(data.len() as u64, &hash, true);
    fs::write(&path, &data).unwrap();
    reject(data.len() as u64, &hash, false);
    reject(data.len() as u64, &"0".repeat(64), true);
    reject(data.len() as u64 - 1, &hash, true);
    fs::hard_link(&path, root.join("link")).unwrap();
    reject(data.len() as u64, &hash, true);
}

#[test]
fn authenticated_http_handoff_holds_locked_file_and_preserves_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("service");
    windows_privacy::create_directory(&root).unwrap();
    for consent in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap()))
            .unwrap()
            .origin();
        let server = thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = BufReader::new(&mut client);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert_eq!(
                line,
                format!(
                    "GET /api/v1/app-update/download/{} HTTP/1.1\r\n",
                    "z".repeat(43)
                )
            );
            let mut cookie = false;
            loop {
                line.clear();
                if input.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if line.to_lowercase().starts_with("cookie:") {
                    assert_eq!(
                        line.split_once(':').unwrap().1.trim(),
                        format!("frppilot_session={}", "a".repeat(64))
                    );
                    cookie = true;
                }
            }
            assert!(cookie);
            let data = fixture();
            let hash = format!("{:x}", Sha256::digest(&data));
            let name = installer_name().unwrap();
            write!(client, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nCache-Control: no-store\r\nX-FRP-Pilot-Version: 999.0.0\r\nX-FRP-Pilot-SHA256: {hash}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
            client.write_all(&data).unwrap();
        });
        let cookie =
            session_header([("frppilot_session", "a".repeat(64).as_str())].into_iter()).unwrap();
        let result = request().start_with(
            &origin,
            cookie,
            &root,
            || true,
            |path| {
                assert_eq!(fs::read(path).unwrap(), fixture());
                assert!(fs::write(path, "tampered").is_err());
                assert!(fs::rename(path, path.with_extension("moved")).is_err());
                if consent {
                    Ok(())
                } else {
                    Err("cancelled")
                }
            },
        );
        server.join().unwrap();
        assert_eq!(result, if consent { Ok(()) } else { Err("cancelled") });
    }
}
