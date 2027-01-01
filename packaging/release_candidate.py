#!/usr/bin/env python3
"""Publish audited exact-main candidate bytes as a prerelease; never claim cold boot."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import tomllib
from urllib.parse import urlencode
import zipfile

from qualification_manifest import expected_names, platform_assets

REPOSITORY = "Xinghe-0203/FrpPilot"
ROOT = Path(__file__).resolve().parent.parent
SHA = re.compile(r"[0-9a-f]{40}")
HASH = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
LIMIT = 512 * 1024 * 1024
METADATA = {"candidate-manifest.json", "SHA256SUMS"}
PROVENANCE = "release-provenance.json"


def digest(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def strict_json(data: bytes):
    def unique(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("duplicate JSON key")
            value[key] = item
        return value
    def finite(_):
        raise ValueError("nonfinite JSON")
    return json.loads(data, object_pairs_hook=unique, parse_constant=finite)


def cli(args: list[str], *, body: bytes | None = None, output=None) -> bytes:
    result = subprocess.run(["gh", *args], input=body, stdout=output or subprocess.PIPE,
                            stderr=subprocess.PIPE, check=False)
    if result.returncode:
        # Never echo token-bearing environment, headers, external response text,
        # or signed artifact URLs into public Actions logs.
        raise RuntimeError(f"GitHub {args[0]} request failed (exit {result.returncode})")
    return result.stdout or b""


def api(path: str, *, body=None, pages=False, method: str | None = None):
    if not path.startswith(f"repos/{REPOSITORY}/"):
        raise ValueError("unexpected API repository")
    args = ["api", "--hostname", "github.com", "--method", method or ("POST" if body is not None else "GET"), path]
    if pages:
        args += ["--paginate", "--slurp"]
    payload = None
    if body is not None:
        args += ["--input", "-"]
        payload = json.dumps(body).encode()
    return strict_json(cli(args, body=payload))


def check_request(env=os.environ):
    sha, version = env.get("EXPECTED_SHA", ""), env.get("PACKAGE_VERSION", "")
    if not SHA.fullmatch(sha) or not VERSION.fullmatch(version):
        raise ValueError("expected a full lowercase main SHA and numeric package version")
    if (env.get("GITHUB_REPOSITORY") != REPOSITORY or env.get("GITHUB_REF") != "refs/heads/main"
            or env.get("GITHUB_EVENT_NAME") != "workflow_dispatch" or env.get("GITHUB_SHA") != sha):
        raise ValueError("publication requires a manual workflow at this repository's exact main commit")
    if not env.get("GITHUB_RUN_ID", "").isdigit() or int(env["GITHUB_RUN_ID"]) <= 0:
        raise ValueError("missing publication run identity")
    return sha, version


def check_versions(version: str):
    for name in ("Cargo.toml", "desktop/Cargo.toml"):
        if tomllib.loads((ROOT / name).read_text(encoding="utf-8"))["package"]["version"] != version:
            raise ValueError(f"package version mismatch: {name}")
    for name in ("web/package.json", "desktop/package.json", "desktop/tauri.conf.json"):
        if strict_json((ROOT / name).read_bytes())["version"] != version:
            raise ValueError(f"package version mismatch: {name}")
    actual = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, check=True).stdout.decode().strip()
    if actual != os.environ["EXPECTED_SHA"]:
        raise ValueError("checkout differs from requested main commit")


def validate_run(run, sha: str, workflow: str):
    if (run.get("head_sha") != sha or run.get("head_branch") != "main" or run.get("event") != "push"
            or run.get("status") != "completed" or run.get("conclusion") != "success"
            or run.get("path") != f".github/workflows/{workflow}"
            or run.get("repository", {}).get("full_name") != REPOSITORY
            or run.get("head_repository", {}).get("full_name") != REPOSITORY
            or type(run.get("id")) is not int or run["id"] <= 0
            or type(run.get("run_attempt")) is not int or run["run_attempt"] <= 0):
        raise ValueError("qualification/audit did not succeed as an exact-main repository push")
    return {"id": run["id"], "attempt": run["run_attempt"]}


def select_run(runs, sha: str, workflow: str):
    matching = [run for run in runs if run.get("head_sha") == sha and run.get("head_branch") == "main" and run.get("event") == "push"]
    if not matching:
        raise ValueError(f"missing exact-main push run: {workflow}")
    # A newer failed/in-progress rerun must never be hidden by an older success.
    latest = max(matching, key=lambda run: (run.get("run_number", 0), run.get("id", 0)))
    return validate_run(latest, sha, workflow)


def gates(sha: str):
    current = api(f"repos/{REPOSITORY}/git/ref/heads/main")
    if current.get("object", {}).get("type") != "commit" or current["object"].get("sha") != sha:
        raise ValueError("main changed; qualify and request its new exact SHA")
    result = {}
    query = urlencode({"head_sha": sha, "branch": "main", "event": "push", "per_page": 100})
    for key, workflow in (("native", "build.yml"), ("audit", "security-audit.yml")):
        pages = api(f"repos/{REPOSITORY}/actions/workflows/{workflow}/runs?{query}", pages=True)
        result[key] = select_run([run for page in pages for run in page["workflow_runs"]], sha, workflow)
    return result


def validate_artifact(artifact, *, name: str, sha: str, run_id: int):
    origin = artifact.get("workflow_run", {})
    if (artifact.get("name") != name or artifact.get("expired") is not False
            or type(artifact.get("id")) is not int or artifact["id"] <= 0
            or not isinstance(artifact.get("digest"), str)
            or not re.fullmatch(r"sha256:[0-9a-f]{64}", artifact["digest"])
            or origin.get("id") != run_id or origin.get("head_sha") != sha
            or origin.get("head_branch") != "main"):
        raise ValueError("artifact lacks exact qualified run provenance or SHA-256 digest")
    return {"id": artifact["id"], "name": name, "digest": artifact["digest"]}


def unpack_exact(archive: Path, dest: Path, names: set[str]):
    dest.mkdir(exist_ok=False)
    with zipfile.ZipFile(archive) as z:
        members = z.infolist()
        if len(members) != len(names) or {m.filename for m in members} != names:
            raise ValueError("artifact contains unexpected, duplicate or missing files")
        for member in members:
            mode = member.external_attr >> 16
            if (member.file_size <= 0 or member.file_size > LIMIT or member.is_dir()
                    or stat.S_IFMT(mode) not in (0, stat.S_IFREG)):
                raise ValueError("artifact member is nonregular, empty or oversized")
            # Fixed allowlisted basenames only. Never extract paths or modes.
            with z.open(member) as source, (dest / member.filename).open("xb") as target:
                count = 0
                while chunk := source.read(1024 * 1024):
                    count += len(chunk)
                    if count > member.file_size or count > LIMIT:
                        raise ValueError("oversized artifact member")
                    target.write(chunk)


def regular_files(directory: Path, expected: set[str]):
    entries = {p.name: p for p in directory.iterdir()}
    if entries.keys() != expected:
        raise ValueError("unexpected or missing release files")
    for path in entries.values():
        metadata = path.lstat()
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1 or not 0 < metadata.st_size <= LIMIT:
            raise ValueError("nonregular, linked, empty or oversized release file")
    return entries


def verify_candidate(directory: Path, *, sha: str, native):
    entries = regular_files(directory, expected_names() | METADATA)
    manifest = strict_json(entries["candidate-manifest.json"].read_bytes())
    if (type(manifest.get("schema")) is not int or manifest["schema"] != 1 or manifest.get("commit") != sha
            or type(manifest.get("run_id")) is not int or manifest["run_id"] != native["id"]
            or type(manifest.get("run_attempt")) is not int or manifest["run_attempt"] != native["attempt"]
            or type(manifest.get("generated_ns")) is not int or manifest["generated_ns"] <= 0
            or manifest.get("event") != "push" or manifest.get("ref") != "refs/heads/main"
            or not isinstance(manifest.get("assets"), dict) or manifest["assets"].keys() != expected_names()):
        raise ValueError("candidate manifest does not identify the successful exact-main run")
    hashes = manifest["assets"]
    for name, value in hashes.items():
        if not isinstance(value, str) or not HASH.fullmatch(value) or digest(entries[name]) != value:
            raise ValueError(f"candidate checksum mismatch: {name}")
    expected_sums = "".join(f"{value}  {name}\n" for name, value in sorted(hashes.items()))
    if entries["SHA256SUMS"].read_bytes() != expected_sums.encode():
        raise ValueError("SHA256SUMS differs from exact candidate manifest")
    return {name: digest(path) for name, path in entries.items()}


def prepare(directory: Path, sha: str, version: str):
    selected = gates(sha)
    native = selected["native"]
    prefix = f"repos/{REPOSITORY}/actions/runs/{native['id']}/artifacts?per_page=100"
    artifacts = [item for page in api(prefix, pages=True) for item in page["artifacts"]]
    candidate = f"qualified-candidate-{native['id']}-{native['attempt']}"
    groups = {f"qualified-{platform}": files for platform, files in platform_assets().items()}
    groups[candidate] = expected_names() | METADATA
    provenance = []
    with tempfile.TemporaryDirectory(prefix="pilot-qualified-") as temporary:
        root = Path(temporary)
        for name, files in groups.items():
            matches = [item for item in artifacts if item.get("name") == name and item.get("expired") is False]
            if len(matches) != 1:
                raise ValueError(f"missing or ambiguous qualified artifact: {name}")
            item = validate_artifact(matches[0], name=name, sha=sha, run_id=native["id"])
            archive = root / (name + ".zip")
            with archive.open("xb") as target:
                cli(["api", "--hostname", "github.com", f"repos/{REPOSITORY}/actions/artifacts/{item['id']}/zip"], output=target)
            if digest(archive) != item["digest"].removeprefix("sha256:"):
                raise ValueError("GitHub artifact archive digest mismatch")
            unpack_exact(archive, root / name, files)
            provenance.append(item)
        hashes = verify_candidate(root / candidate, sha=sha, native=native)
        for name, files in groups.items():
            for filename in files:
                if digest(root / name / filename) != hashes[filename]:
                    raise ValueError("candidate differs from the original qualified platform artifact")
        directory.mkdir(exist_ok=False)
        for name in hashes:
            (root / candidate / name).replace(directory / name)
    record = {"schema": 1, "repository": REPOSITORY, "commit": sha, "version": version,
              "qualification": selected, "artifacts": provenance, "files": hashes,
              "publication_run_id": int(os.environ["GITHUB_RUN_ID"]),
              "prerelease": True, "windows_cold_boot_independently_verified": False}
    (directory / PROVENANCE).write_text(json.dumps(record, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    value = digest(directory / PROVENANCE)
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        output.write(f"provenance_sha256={value}\n")
    print(f"Verified {len(expected_names())} assets for {sha}; prerequisite run IDs: native={native['id']}, audit={selected['audit']['id']}")


def verify_bundle(directory: Path, *, sha: str, version: str, provenance_hash: str):
    entries = regular_files(directory, expected_names() | METADATA | {PROVENANCE})
    if not HASH.fullmatch(provenance_hash) or digest(entries[PROVENANCE]) != provenance_hash:
        raise ValueError("verified-job provenance digest mismatch")
    record = strict_json(entries[PROVENANCE].read_bytes())
    if (type(record.get("schema")) is not int or record["schema"] != 1 or record.get("repository") != REPOSITORY or record.get("commit") != sha
            or record.get("version") != version or record.get("prerelease") is not True
            or record.get("windows_cold_boot_independently_verified") is not False
            or record.get("publication_run_id") != int(os.environ["GITHUB_RUN_ID"])
            or not isinstance(record.get("files"), dict) or record["files"].keys() != expected_names() | METADATA):
        raise ValueError("publication bundle provenance mismatch")
    for name, value in record["files"].items():
        if not isinstance(value, str) or not HASH.fullmatch(value) or digest(entries[name]) != value:
            raise ValueError("publication bundle bytes changed after verification")
    return record


def assert_new_tag(tag: str):
    refs = api(f"repos/{REPOSITORY}/git/matching-refs/tags/{tag}")
    if any(ref.get("ref") == f"refs/tags/{tag}" for ref in refs):
        raise ValueError("tag already exists; tags and releases are never replaced")
    releases = api(f"repos/{REPOSITORY}/releases?per_page=100", pages=True)
    if any(release.get("tag_name") == tag for page in releases for release in page):
        raise ValueError("release already exists, including drafts; inspect it manually")


def publish(directory: Path, sha: str, version: str):
    record = verify_bundle(directory, sha=sha, version=version, provenance_hash=os.environ.get("PROVENANCE_SHA256", ""))
    if gates(sha) != record["qualification"]:
        raise ValueError("qualified/audited run changed after preparation")
    tag = "v" + version
    assert_new_tag(tag)
    base = f"https://github.com/{REPOSITORY}"
    selected = record["qualification"]
    notes = f"""# FRP Pilot {tag} 预发行

提供 Windows x64、ARM64 安装包，Linux x64、ARM64 桌面包和 Web 服务包，以及 Windows x64 安装修复工具。

- **启动与保活**　登录自启的托盘程序可在自管后台异常退出后有限次重启。Windows 独立开机后台由计划任务恢复，桌面端核验身份后重新连接。
- **断网重连**　自动启动时按故障类型处理重试，保留显式的登录失败退出策略。网络退避和进程崩溃分别计数，手动停止会取消等待。
- **诊断**　运行日志新增「启动与诊断」，提供跨重启事件、恢复提示和脱敏导出。原始客户端日志仍只保留在内存中。
- **网络监控**　总览支持快速切换网卡、调整采样间隔和查看历史读数。监控设置增加实时预览，FRPS 区间统计识别断样和计数重置。
- **Windows 升级**　v1.0.0 至 v1.0.6 用户请先保存再运行安装包。简体中文安装器识别到已有全机安装后沿用原目录覆盖升级。手动升级完成后，请从开始菜单打开 FRP Pilot 并检查转发。v0.1.0 按用户安装，请先备份、关闭自启、停止连接并退出，卸载旧版时保留用户数据。从 v1.0.7 开始，桌面端可选择「立即下载并安装」，授权成功后退出并进入安装程序。
- **性能**　配置、运行状态及客户端日志支持条件请求，数据未变时复用已验证的会话内结果。

主窗口 × 和 Alt+F4 仍会最小化到任务栏并保持转发。安装前请先备份配置。

Windows 安装器会先请求同账户桌面退出，停止已核实的开机任务并等待受管连接释放。升级期间转发会中断。若旧程序文件已丢失且仍被残留任务阻止，请用原登记账户直接双击 `FRP-Pilot-Repair.exe`，无需提权。工具验证通过并经你确认后才会移除该账户的残留任务。

**Windows 登录前开机启动尚未完成 x64、ARM64 两架构独立实机冷启动验证。本预发行不代表生产冷启动验收通过。** 计划任务按需启动、Session 0 和本地测试不能替代断电重启后无人登录的实际转发验证。fnOS 未经真机验收，未附 FPK。

- 精确源提交：[{sha}]({base}/commit/{sha})
- [四平台原生构建与资格检查]({base}/actions/runs/{selected['native']['id']})
- [独立依赖安全审计]({base}/actions/runs/{selected['audit']['id']})
- 附件复用上述 main push 运行中已验证的原始字节，没有在发布步骤重编译。
- 下载后使用 `SHA256SUMS` 校验安装包。`candidate-manifest.json` 与 `release-provenance.json` 记录提交、运行编号及校验值。

安装前请备份本地配置。需要无人值守运行时，请先在目标环境完成冷启动验证。
"""
    with tempfile.TemporaryDirectory(prefix="pilot-release-") as temporary:
        temporary = Path(temporary)
        api(f"repos/{REPOSITORY}/git/refs", body={"ref": f"refs/tags/{tag}", "sha": sha})
        ref = api(f"repos/{REPOSITORY}/git/ref/tags/{tag}")
        if ref.get("object", {}).get("type") != "commit" or ref["object"].get("sha") != sha:
            raise ValueError("new tag does not match requested main commit")
        draft = api(f"repos/{REPOSITORY}/releases", body={
            "tag_name": tag, "target_commitish": sha, "name": f"FRP Pilot {tag} 预发行", "body": notes,
            "draft": True, "prerelease": True, "make_latest": "false"})
        release_id = draft.get("id")
        if type(release_id) is not int or release_id <= 0 or draft.get("tag_name") != tag:
            raise ValueError("GitHub did not return the newly created draft identity")
        files = regular_files(directory, expected_names() | METADATA | {PROVENANCE})
        cli(["release", "upload", tag, "--repo", REPOSITORY, *[str(files[name].resolve()) for name in sorted(files)]])
        downloaded = temporary / "downloaded"
        downloaded.mkdir()
        cli(["release", "download", tag, "--repo", REPOSITORY, "--dir", str(downloaded)])
        verify_bundle(downloaded, sha=sha, version=version, provenance_hash=os.environ["PROVENANCE_SHA256"])
        # GitHub's tag lookup is for published releases; a draft must be
        # addressed by the ID returned by its creation response.
        release = api(f"repos/{REPOSITORY}/releases/{release_id}")
        if release.get("draft") is not True or release.get("prerelease") is not True:
            raise ValueError("expected an unpublished prerelease draft")
        if {asset["name"] for asset in release.get("assets", [])} != files.keys() or len(release["assets"]) != len(files):
            raise ValueError("draft asset set differs from verified bundle")
        if gates(sha) != selected:
            raise ValueError("main or prerequisite runs changed during draft upload; draft left unpublished")
        ref = api(f"repos/{REPOSITORY}/git/ref/tags/{tag}")
        if ref.get("object", {}).get("type") != "commit" or ref["object"].get("sha") != sha:
            raise ValueError("tag changed during upload; draft left unpublished")
        api(f"repos/{REPOSITORY}/releases/{release_id}", method="PATCH", body={"draft": False, "prerelease": True, "make_latest": "false"})
        final = api(f"repos/{REPOSITORY}/releases/{release_id}")
        if final.get("draft") is not False or final.get("prerelease") is not True:
            raise ValueError("GitHub did not confirm prerelease publication")
    print(f"Published prerelease: {base}/releases/tag/{tag}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("prepare", "publish"))
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    sha, version = check_request()
    check_versions(version)
    if args.operation == "prepare":
        prepare(args.output, sha, version)
    else:
        publish(args.output, sha, version)


if __name__ == "__main__":
    main()
