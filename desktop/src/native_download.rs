//! Save prepared attachments without relying on platform WebView download callbacks.
//! Native code owns the route, one session cookie, and a private destination.
use reqwest::{blocking::Client, header, redirect, StatusCode};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use url::{Origin, Url};

#[cfg(windows)]
pub mod install;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Export,
    Installer,
}
impl Kind {
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Self::Export => &[
                "frpc.toml",
                "frpc.redacted.toml",
                "frp-pilot-diagnostics.txt",
                "frp-pilot-template.json",
                "frp-pilot-private-backup.json",
            ],
            Self::Installer => &[
                "FRP-Pilot-windows-x64.exe",
                "FRP-Pilot-windows-arm64.exe",
                "FRP-Pilot-linux-x64.deb",
                "FRP-Pilot-linux-arm64.deb",
            ],
        }
    }
    fn byte_limit(self) -> u64 {
        match self {
            Self::Export => 16 * 1024 * 1024,
            Self::Installer => 1024 * 1024 * 1024,
        }
    }
    fn endpoint(self) -> &'static str {
        match self {
            Self::Export => "/api/v1/exports/download/",
            Self::Installer => "/api/v1/app-update/download/",
        }
    }
}

pub fn download_navigation(url: &Url) -> bool {
    url.path().starts_with("/__native/download/")
        || url.path().starts_with(Kind::Export.endpoint())
        || url.path().starts_with(Kind::Installer.endpoint())
}

pub fn request_url(url: &Url, origin: &Origin) -> Option<(Url, Kind)> {
    if &url.origin() != origin
        || url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().unwrap_or(0) == 0
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    for (prefix, kind) in [
        ("/__native/download/exports/", Kind::Export),
        ("/__native/download/app-update/", Kind::Installer),
        (Kind::Export.endpoint(), Kind::Export),
        (Kind::Installer.endpoint(), Kind::Installer),
    ] {
        if let Some(ticket) = url.path().strip_prefix(prefix) {
            if ticket.len() != 43
                || !ticket
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return None;
            }
            let mut request = url.clone();
            request.set_path(&format!("{}{ticket}", kind.endpoint()));
            return Some((request, kind));
        }
    }
    None
}

const SESSION_COOKIE: &str = "frppilot_session";

/// Never forward other cookies or accept an ambiguous duplicate session.
pub fn session_header<'a>(
    cookies: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<header::HeaderValue> {
    let mut selected = None;
    for (name, value) in cookies {
        if name != SESSION_COOKIE {
            continue;
        }
        if selected.is_some() || value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let mut header =
            header::HeaderValue::from_str(&format!("{SESSION_COOKIE}={value}")).ok()?;
        header.set_sensitive(true);
        selected = Some(header);
    }
    selected
}

fn single_header<'a>(
    headers: &'a header::HeaderMap,
    name: impl header::AsHeaderName,
) -> Option<&'a str> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let first = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    Some(first)
}

fn attachment_name<'a>(value: &'a str, kind: Kind) -> Option<&'static str> {
    let name = value
        .strip_prefix("attachment; filename=\"")?
        .strip_suffix('"')?;
    kind.names()
        .iter()
        .copied()
        .find(|allowed| *allowed == name)
}

fn metadata(
    headers: &header::HeaderMap,
    kind: Kind,
) -> Option<(&'static str, u64, Option<String>)> {
    if single_header(headers, header::CONTENT_TYPE)? != "application/octet-stream"
        || single_header(headers, header::CACHE_CONTROL)? != "no-store"
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key(header::TRANSFER_ENCODING)
    {
        return None;
    }
    let name = attachment_name(single_header(headers, header::CONTENT_DISPOSITION)?, kind)?;
    let length = single_header(headers, header::CONTENT_LENGTH)?;
    if length.is_empty() || !length.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let size: u64 = length.parse().ok()?;
    if size > kind.byte_limit() || (kind == Kind::Installer && size == 0) {
        return None;
    }
    let sha = match kind {
        Kind::Installer => {
            let sha = single_header(headers, "x-frp-pilot-sha256")?;
            if sha.len() != 64
                || !sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return None;
            }
            Some(sha.to_owned())
        }
        Kind::Export => None,
    };
    Some((name, size, sha))
}

/// Write to an exclusive private temporary file and publish without replacing
/// an existing pathname. Any failed transfer removes only its own reservation.
/// Caller must provide a new private transfer directory under verified root.
fn write_verified(
    mut body: impl Read,
    final_path: &Path,
    size: u64,
    sha: Option<&str>,
) -> Result<(), &'static str> {
    let partial = final_path.with_file_name(".partial");
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&partial).map_err(|_| "无法创建私有下载文件")?;
    let result = (|| {
        let mut buffer = [0u8; 65536];
        let mut read = 0u64;
        let mut hasher = Sha256::new();
        loop {
            let count = body.read(&mut buffer).map_err(|_| "读取附件失败")?;
            if count == 0 {
                break;
            }
            read += count as u64;
            if read > size {
                return Err("附件长度超出声明");
            }
            file.write_all(&buffer[..count])
                .map_err(|_| "写入附件失败")?;
            if sha.is_some() {
                hasher.update(&buffer[..count]);
            }
        }
        if read != size {
            return Err("附件长度校验失败");
        }
        if let Some(expected) = sha {
            if format!("{:x}", hasher.finalize()) != expected {
                return Err("安装包 SHA-256 校验失败");
            }
        }
        file.sync_all().map_err(|_| "同步附件失败")?;
        Ok(())
    })();
    drop(file);
    // The unique private directory is on the same filesystem. hard_link is
    // atomic and fails if destination already exists, unlike overwrite-rename.
    let result = result
        .and_then(|()| fs::hard_link(&partial, final_path).map_err(|_| "无法安全发布下载文件"));
    let _ = fs::remove_file(&partial);
    result
}

pub fn save(
    selected: &Url,
    expected_origin: &Origin,
    kind: Kind,
    cookie: header::HeaderValue,
    root: &Path,
) -> Result<PathBuf, &'static str> {
    let response = fetch(selected, expected_origin, kind, cookie)?;
    let (name, size, sha) = metadata(response.headers(), kind).ok_or("附件响应校验失败")?;
    publish(response, kind, root, name, size, sha.as_deref())
}

fn fetch(
    selected: &Url,
    expected_origin: &Origin,
    kind: Kind,
    cookie: header::HeaderValue,
) -> Result<reqwest::blocking::Response, &'static str> {
    let (url, actual_kind) = request_url(selected, expected_origin).ok_or("非法下载地址")?;
    if actual_kind != kind || &url != selected {
        return Err("非法下载地址");
    }
    // HTTP is restricted to exact current loopback origin. Never use ambient
    // proxies, redirect, external URL, browser cookies or arbitrary headers.
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|_| "无法初始化本地下载连接")?;
    let response = client
        .get(url.clone())
        .header(header::COOKIE, cookie)
        .send()
        .map_err(|_| "本地附件请求失败")?;
    if response.status() != StatusCode::OK || response.url() != &url {
        return Err("附件授权已失效或下载请求失败，请重新准备");
    }
    Ok(response)
}

fn publish(
    response: reqwest::blocking::Response,
    kind: Kind,
    root: &Path,
    name: &str,
    size: u64,
    sha: Option<&str>,
) -> Result<PathBuf, &'static str> {
    let destination = super::reserve_download_destination(root, kind, Path::new(name))
        .ok_or("无法创建私有下载目录")?;
    if let Err(error) = write_verified(response, &destination, size, sha) {
        if let Some(parent) = destination.parent() {
            let _ = fs::remove_dir(parent);
        }
        return Err(error);
    }
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn headers(kind: Kind, length: &str) -> header::HeaderMap {
        let mut h = header::HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            "application/octet-stream".parse().unwrap(),
        );
        h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        h.insert(header::CONTENT_LENGTH, length.parse().unwrap());
        h.insert(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", kind.names()[0])
                .parse()
                .unwrap(),
        );
        h
    }

    #[test]
    fn routes_headers_and_session_are_strictly_scoped() {
        let base = Url::parse("http://127.0.0.1:12345/").unwrap();
        let origin = base.origin();
        let path = format!("__native/download/exports/{}", "a".repeat(43));
        let (url, kind) = request_url(&base.join(&path).unwrap(), &origin).unwrap();
        assert!(kind == Kind::Export && url.path().starts_with(Kind::Export.endpoint()));
        assert!(request_url(&base.join(&(path.clone() + "?x=1")).unwrap(), &origin).is_none());
        assert!(request_url(
            &base.join("api/v1/exports/download/short").unwrap(),
            &origin
        )
        .is_none());
        assert!(request_url(
            &Url::parse(&format!("http://127.0.0.1:54321/{path}")).unwrap(),
            &origin
        )
        .is_none());

        let cookie = "a".repeat(64);
        assert!(
            session_header([("other", "bad"), (SESSION_COOKIE, &cookie)].into_iter())
                .unwrap()
                .is_sensitive()
        );
        assert!(session_header(
            [(SESSION_COOKIE, &cookie[..]), (SESSION_COOKIE, &cookie[..])].into_iter()
        )
        .is_none());
        assert!(session_header([(SESSION_COOKIE, "bad")].into_iter()).is_none());
        assert!(metadata(&headers(Kind::Export, "12"), Kind::Export).is_some());
        assert!(metadata(&headers(Kind::Export, "16777217"), Kind::Export).is_none());
        let mut update = headers(Kind::Installer, "3");
        assert!(metadata(&update, Kind::Installer).is_none());
        update.insert("x-frp-pilot-sha256", "a".repeat(64).parse().unwrap());
        assert!(metadata(&update, Kind::Installer).is_some());
        update.append(header::CONTENT_LENGTH, "4".parse().unwrap());
        assert!(metadata(&update, Kind::Installer).is_none());
    }

    #[test]
    fn exact_bytes_hash_no_overwrite_and_partial_cleanup() {
        let root =
            std::env::temp_dir().join(format!("frp-native-verify-{}", rand::random::<u64>()));
        super::super::create_private_download_child(&root).unwrap();
        let path = root.join("verified");
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        assert!(write_verified(Cursor::new(b"abc"), &path, 3, Some(&hash)).is_ok());
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        assert!(write_verified(Cursor::new(b"xyz"), &path, 3, None).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        let bad = root.join("bad");
        assert!(write_verified(Cursor::new(b"abc"), &bad, 3, Some(&"0".repeat(64))).is_err());
        assert!(write_verified(Cursor::new(b"abc"), &bad, 4, None).is_err());
        assert!(write_verified(Cursor::new(b"abcd"), &bad, 3, None).is_err());
        assert!(!bad.exists() && !root.join(".partial").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn http_attachment_round_trip_with_unusable_ambient_proxy() {
        // Run in an isolated test child to test hostile ambient HTTP proxy
        // variables without mutating the parent process environment.
        if std::env::var_os("FRP_PILOT_NATIVE_HTTP_TEST_CHILD").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "native_download::tests::http_attachment_round_trip_with_unusable_ambient_proxy", "--nocapture"])
                .env("FRP_PILOT_NATIVE_HTTP_TEST_CHILD", "1")
                .env("HTTP_PROXY", "http://127.0.0.1:1")
                .env("http_proxy", "http://127.0.0.1:1")
                .env("ALL_PROXY", "http://127.0.0.1:1")
                .env("all_proxy", "http://127.0.0.1:1")
                .env("NO_PROXY", "")
                .env("no_proxy", "")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        use std::io::BufRead;
        use std::net::TcpListener;
        let root = std::env::temp_dir().join(format!("frp-native-http-{}", rand::random::<u64>()));
        super::super::create_private_download_child(&root).unwrap();
        let cookie = "a".repeat(64);
        let header = session_header([(SESSION_COOKIE, cookie.as_str())].into_iter()).unwrap();
        let transfer = |kind: Kind, response: Vec<u8>| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let origin = base.origin();
            let ticket = "b".repeat(43);
            let url = base.join(&format!("{}{ticket}", kind.endpoint())).unwrap();
            let expected_path = url.path().to_owned();
            let expected_cookie = cookie.clone();
            let serving = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        _ => panic!("loopback HTTP fixture did not receive request"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {expected_path} HTTP/1.1\r\n"));
                let mut cookie_count = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("cookie:") {
                        assert_eq!(
                            line.trim().split_once(':').unwrap().1.trim(),
                            format!("{SESSION_COOKIE}={expected_cookie}")
                        );
                        cookie_count += 1;
                    }
                }
                assert_eq!(cookie_count, 1);
                drop(reader);
                socket.write_all(&response).unwrap();
                drop(socket);
                // A client must not follow redirects, not even same-origin.
                listener.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                assert!(listener.accept().is_err());
            });
            let result = save(&url, &origin, kind, header.clone(), &root);
            serving.join().unwrap();
            result
        };
        let body = b"fixture";
        let hash = format!("{:x}", Sha256::digest(body));
        let attachment = |name: &str, length: usize, sha: Option<&str>, payload: &[u8]| {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\nCache-Control: no-store\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n"
            );
            if let Some(sha) = sha {
                response.push_str(&format!("X-FRP-Pilot-SHA256: {sha}\r\n"));
            }
            response.push_str("\r\n");
            let mut response = response.into_bytes();
            response.extend_from_slice(payload);
            response
        };
        let export = transfer(
            Kind::Export,
            attachment("frpc.toml", body.len(), None, body),
        )
        .unwrap();
        assert_eq!(fs::read(&export).unwrap(), body);
        let installer = transfer(
            Kind::Installer,
            attachment("FRP-Pilot-windows-x64.exe", body.len(), Some(&hash), body),
        )
        .unwrap();
        assert_eq!(fs::read(&installer).unwrap(), body);
        assert!(transfer(
            Kind::Installer,
            attachment(
                "FRP-Pilot-windows-x64.exe",
                body.len(),
                Some(&"0".repeat(64)),
                body
            )
        )
        .is_err());
        assert!(transfer(
            Kind::Export,
            attachment("frpc.toml", body.len() + 1, None, body)
        )
        .is_err());
        assert!(transfer(
            Kind::Export,
            attachment("unapproved.exe", body.len(), None, body)
        )
        .is_err());
        assert!(transfer(Kind::Export, b"HTTP/1.1 302 Found\r\nLocation: /forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()).is_err());
        let dirs: Vec<_> = fs::read_dir(root.join("downloads")).unwrap().collect();
        assert_eq!(
            dirs.len(),
            2,
            "failed native saves must not leave partial files"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
