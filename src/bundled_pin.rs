// Official fatedier/frp release asset pins, independently verified against the
// publisher's expanded GitHub release assets. Update with the native fixture
// and packaging tests when deliberately advancing the bundled core.
pub const VERSION: &str = "0.72.1";
pub const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
pub fn archive_sha256(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("linux", "amd64") => "2cd1ea94ad059d457d52a74a5346fa7807ed196187405e834f5547df20ee4394",
        ("linux", "arm64") => "3e871c34999cc25a20078fe3ccd3e58c6bdd339abe7a07320c5431cb08f0ce2d",
        ("windows", "amd64") => "a84999c49c57a6a984b294b569b4432529a526d3772e213da21eb8a2802f4e25",
        ("windows", "arm64") => "3f32faa3c893a044372fd028f4fd52458d5b048337692d92bad812525e41a758",
        _ => return None,
    })
}
