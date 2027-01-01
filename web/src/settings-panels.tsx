import React, { useEffect, useRef, useState } from "react";
import { desktopBridge } from "./desktop";
import { CloudDownload, Shield, RefreshCw } from "lucide-react";
import {
  api,
  exportText,
  attachmentUrl,
  type PreparedUpdate,
  date,
  size,
  type Backup,
  type BackupImport,
  type AppUpdate,
} from "./api";
import {
  Button,
  Card,
  Field,
  Badge,
  monitorNote,
  type Notice,
} from "./components";
function safeOfficialRelease(raw: string | null | undefined) {
  if (!raw) return null;
  try {
    const u = new URL(raw);
    if (
      u.protocol === "https:" &&
      u.hostname === "github.com" &&
      !u.username &&
      !u.password &&
      !u.port &&
      u.pathname.startsWith("/Xinghe-0203/FrpPilot/releases/")
    )
      return u.href;
  } catch {}
  return null;
}
export function BackupPanel({
  onImported,
  desktop=false,
}: {
  desktop?:boolean;
  onImported: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false),
    [notification, setNotification] = useState<Notice | null>(null),
    [backup, setBackup] = useState<Backup | null>(null),
    [preview, setPreview] = useState<BackupImport | null>(null),
    [duplicates, setDuplicates] = useState<"reject" | "rename" | "skip">(
      "reject",
    );
  const download = async (redacted: boolean) => {
    if (
      !redacted &&
      !window.confirm(
        "完整备份包含明文 Token、访问密钥和服务器等敏感配置。只应保存到您信任的设备，确定下载？",
      )
    )
      return;
    setBusy(true);
    setNotification(null);
    try {
      // Server builds backups directly: never re-upload plaintext backup content.
      await exportText("frp-pilot-" + (redacted ? "template" : "private-backup") + ".json",undefined,desktop);
      setNotification({
        kind: "success",
        text: redacted
          ? "已提交脱敏模板下载（不是完整备份）"
          : "已提交完整私有备份下载，请妥善保管",
      });
    } catch (e) {
      setNotification({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  };
  const checkBackup = async (file: File) => {
    setBusy(true);
    setPreview(null);
    setBackup(null);
    setNotification(null);
    try {
      if (file.size > 16 * 1024 * 1024) throw Error("备份文件超过 16 MiB 限制");
      const contents = await file.text();
      let x: Backup;
      try {
        x = JSON.parse(contents);
      } catch {
        // SyntaxError can include an excerpt of the private file.
        throw Error("备份不是有效的 JSON 文件，请检查文件是否完整。");
      }
      if (
        !x || x.schema_version !== 1 ||
        !Array.isArray(x.profiles) ||
        typeof x.redacted !== "boolean"
      )
        throw Error("需要受支持的备份或脱敏模板");
      setBackup(x);
      setNotification({
        kind: "success",
        text:
          "已载入 " +
          x.profiles.length +
          " 个" +
          (x.redacted ? "脱敏模板（导入后必须重新配置服务器和凭据）" : "配置") +
          "，尚未写入。请先预演。",
      });
    } catch (e) {
      setNotification({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  };
  const run = async (dry: boolean) => {
    if (!backup || busy || (!dry && !preview?.dry_run)) return;
    if (
      !dry &&
      !window.confirm(
        "导入这些配置？新配置将禁用，不覆盖现有配置，也不会自动启动。",
      )
    )
      return;
    setBusy(true);
    setNotification(null);
    try {
      const v = await api<BackupImport>("/backup/import", "POST", {
        backup,
        dry_run: dry,
        duplicates,
        preview_revision: dry ? undefined : preview?.preview_revision,
      });
      if (v.dry_run !== dry || !/^[a-f0-9]{64}$/.test(v.preview_revision) ||
          (!dry && v.preview_revision !== preview?.preview_revision) ||
          !Array.isArray(v.imported) || !Array.isArray(v.skipped) || !Array.isArray(v.warnings) ||
          v.imported.length + v.skipped.length !== backup.profiles.length)
        throw Error(dry ? "预演结果不完整，请重新检查备份。" : "无法确认导入结果，请刷新连接列表核对，避免重复导入。");
      setPreview(v);
      if (!dry) {
        setBackup(null);
        setNotification({
          kind: "success",
          text:
            "导入完成：新增 " +
            v.imported.length +
            "，跳过 " +
            v.skipped.length +
            "。",
        });
        try {
          await onImported();
        } catch {
          setNotification({kind:"error",text:"已完成导入，但连接列表刷新失败。请刷新查看，无需重复导入。"});
        }
      }
    } catch (e) {
      setPreview(null);
      setNotification({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="备份与恢复" subtitle="本地文件导出、导入预演及重复配置处理。">
      <div className="actions">
        <Button disabled={busy} onClick={() => void download(true)}>
          <CloudDownload size={15} />
          脱敏模板
        </Button>
        <Button disabled={busy} onClick={() => void download(false)}>
          <Shield size={15} />
          完整私有备份
        </Button>
      </div>
      <p className="small muted" style={{ marginTop: 10 }}>
        完整备份保存明文 FRP
        凭据，请离线妥善保存；脱敏模板不能用于完整恢复。脱敏模板可导入作为新配置起点，但需重新填写真实端点、名称和凭据。导入不会覆盖已有配置或自动启动连接。
      </p>
      <div className="form-section">
        <h3>导入备份</h3>
        <div className="form-grid">
          <Field label="选择 JSON 备份">
            <span className="local-file-control">
              <span>
                {backup
                  ? backup.profiles.length + " 个配置已选择"
                  : "选择备份文件"}
              </span>
              <input
                aria-label="选择 JSON 备份"
                type="file"
                disabled={busy}
                accept="application/json,.json"
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  if (f) void checkBackup(f);
                  e.target.value = "";
                }}
              />
            </span>
          </Field>
          <Field label="重复名称处理">
            <select
              disabled={busy}
              value={duplicates}
              onChange={(e) => {
                setDuplicates(e.target.value as typeof duplicates);
                setPreview(null);
              }}
            >
              <option value="reject">拒绝整个导入</option>
              <option value="rename">自动重命名</option>
              <option value="skip">跳过重复配置</option>
            </select>
          </Field>
        </div>
        <div className="actions" style={{ marginTop: 14 }}>
          <Button disabled={!backup || busy} onClick={() => void run(true)}>
            检查 / 预演
          </Button>
          <Button
            kind="primary"
            disabled={!backup || busy || !preview?.dry_run || !preview.imported.length}
            onClick={() => void run(false)}
          >
            确认导入
          </Button>
        </div>
        {preview && (
          <div style={{ marginTop: 14 }}>
            <Badge>{preview.dry_run ? "预演" : "导入结果"}</Badge>
            <p className="small muted" style={{ marginTop: 8 }}>
              {preview.imported.length} 个
              {preview.dry_run ? "待新增" : "已新增"}，{preview.skipped.length}{" "}
              个跳过。
            </p>
            <ul className="backup-result">
              {preview.imported.map((r, i) => (
                <li key={"i" + i}>新增：{r.name}</li>
              ))}
              {preview.skipped.map((r, i) => (
                <li key={"s" + i}>
                  跳过：{r.name} ({r.reason})
                </li>
              ))}
              {preview.warnings.map((r, i) => (
                <li key={"w" + i}>{monitorNote(r)}</li>
              ))}
            </ul>
          </div>
        )}
      </div>
      {notification && (
        <div
          style={{ margin: "12px 0 0" }}
          className={"banner " + notification.kind}
          role="status"
        >
          {notification.text}
        </div>
      )}
    </Card>
  );
}
function updateFailure(error: unknown) {
  const message = error instanceof Error ? error.message : String(error);
  if (/rate limit|HTTP 429/i.test(message)) return "GitHub 请求次数已达上限，请稍后再检查更新。";
  if (/timed out|interrupted|establish HTTPS|HTTPS request failed/i.test(message))
    return "连接 GitHub 超时或下载中断，请检查网络和代理后重试。";
  if (/already in progress/i.test(message)) return "已有安装包正在下载，请稍后再试。";
  if (/not enough free space/i.test(message)) return "磁盘空间不足，请清理数据目录所在磁盘后重试。";
  if (/mismatch|disagrees|checksum|sha256sums/i.test(message))
    return "安装包或校验清单未通过验证，已停止下载。请核对官方发行页面。";
  if (/no matching newer/i.test(message)) return "可用版本已经变化，请重新检查软件更新。";
  return message;
}

function checkedUpdate(value: AppUpdate): AppUpdate {
  const asset = value?.asset;
  if (typeof value?.current_version !== "string" || typeof value.update_available !== "boolean" ||
      !["available","asset_unavailable","no_release","up_to_date"].includes(value.status) ||
      [value.latest_version, value.compatible_version, value.published_at, value.release_url]
        .some(v => v != null && typeof v !== "string") ||
      (value.status === "available" && (!asset || !value.update_available || !value.latest_version)) ||
      (asset && (value.status !== "available" || typeof asset.name !== "string" ||
        !safeOfficialRelease(asset.url) || !Number.isSafeInteger(asset.size) || asset.size <= 0 ||
        typeof asset.sha256 !== "string" || !/^[a-f0-9]{64}$/i.test(asset.sha256)))) {
    throw Error("版本信息不完整，请重新检查软件更新。");
  }
  return value;
}

export function AppUpdatePanel({ desktop = false, active = true }: { desktop?: boolean; active?: boolean }) {
  const bridge = desktop ? desktopBridge() : undefined;
  const canInstall = bridge?.platform === "windows" && bridge.installUpdate === true;
  const inFlight = useRef<AbortController | null>(null);
  const [stage, setStage] = useState<"idle" | "fetch" | "install" | "started">("idle");
  const preparing = stage !== "idle";
  const [result, setResult] = useState<AppUpdate | null>(null),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [prepared, setPrepared] = useState<
      (PreparedUpdate & { expiresAt: number }) | null
    >(null);
  useEffect(() => {
    // Changing pages must not leave a pending download that later quits the
    // application. After handoff, only the native installer controls exit.
    if (!active) inFlight.current?.abort();
    return () => inFlight.current?.abort();
  }, [active]);
  useEffect(() => {
    if (!prepared) return;
    const timer = setTimeout(
      () => setPrepared(null),
      Math.max(0, prepared.expiresAt - Date.now()),
    );
    return () => clearTimeout(timer);
  }, [prepared]);
  const check = async () => {
    setBusy(true);
    setError("");
    setResult(null);
    setPrepared(null);
    try {
      setResult(checkedUpdate(await api<AppUpdate>("/app-update")));
    } catch (e) {
      setError(updateFailure(e));
    } finally {
      setBusy(false);
    }
  };
  const release = safeOfficialRelease(result?.release_url),
    file = safeOfficialRelease(result?.asset?.url),
    manifest = safeOfficialRelease(result?.asset?.checksums_url);
  const prepare = async (install = false) => {
    if (!active || preparing || inFlight.current || !result?.asset || !result.latest_version || !result.update_available || !manifest)
      return;
    const version = result.compatible_version ?? result.latest_version;
    const controller = new AbortController();
    inFlight.current = controller;
    setStage("fetch");
    setPrepared(null);
    setError("");
    try {
      if (install) {
        const prefix = "https://github.com/Xinghe-0203/FrpPilot/releases/download/v" + version + "/";
        if (!canInstall || !/^\d+\.\d+\.\d+$/.test(version) ||
            !/^FRP-Pilot-windows-(x64|arm64)\.exe$/.test(result.asset.name) ||
            file !== prefix + result.asset.name || manifest !== prefix + "SHA256SUMS") {
          throw Error("无法确认 Windows 正式版安装包，请重新检查更新。");
        }
      }
      const v = await api<PreparedUpdate>("/app-update/prepare", "POST", {
        version,
      }, controller.signal);
      controller.signal.throwIfAborted();
      if (
        typeof v?.ticket !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(v.ticket) ||
        v.name !== result.asset.name ||
        v.size !== result.asset.size ||
        typeof v.sha256 !== "string" || v.sha256.toLowerCase() !== result.asset.sha256.toLowerCase() ||
        !Number.isFinite(v.expires_in_seconds) ||
        v.expires_in_seconds <= 0
      )
        throw Error("下载校验回执与官方版本信息不一致，已拒绝提供链接");
      if (install && bridge) {
        if (desktopBridge() !== bridge) throw Error("桌面会话已更换，请重新检查更新。");
        setStage("install");
        const response = await bridge.request<{started: boolean}>("install-update", { ticket: v.ticket, version });
        if (response?.started !== true) throw Error("未确认安装程序已启动，请先检查安装窗口。");
        setStage("started");
        return;
      }
      setPrepared({
        ...v,
        expiresAt: Date.now() + v.expires_in_seconds * 1000,
      });
    } catch (e) {
      if (!controller.signal.aborted) setError(updateFailure(e));
    } finally {
      inFlight.current = null;
      setStage(current => current === "started" ? current : "idle");
    }
  };
  return (
    <Card
      title="软件更新"
      subtitle="仅检查 FRP Pilot 正式版。FRP 核心请在「FRP 版本」中更新。"
      action={
        <Button disabled={busy || preparing} onClick={() => void check()}>
          <RefreshCw size={15} />
          {busy ? "正在检查…" : "检查软件更新"}
        </Button>
      }
    >
      {error && <div className="banner error" role="alert">{error}</div>}
      {result ? (
        <>
          <div className="info-list">
            <div className="info-row">
              <span className="muted">当前版本</span>
              <strong>{result.current_version}</strong>
            </div>
            <div className="info-row">
              <span className="muted">最新正式版</span>
              <strong>{result.latest_version ?? "—"}</strong>
            </div>
            {result.compatible_version &&
              result.compatible_version !== result.latest_version && (
                <div className="info-row">
                  <span className="muted">可下载兼容版本</span>
                  <strong>{result.compatible_version}</strong>
                </div>
              )}
            <div className="info-row">
              <span className="muted">发布时间</span>
              <strong>{date(result.published_at)}</strong>
            </div>
            <div className="info-row">
              <span className="muted">发布状态</span>
              <Badge kind={result.status === "available" ? "good" : "neutral"}>
                {(
                  {
                    no_release: "暂无正式发行",
                    up_to_date: "暂无更新的正式版",
                    available: "可用新版本",
                    asset_unavailable: "该平台暂无安装包",
                  } as Record<string, string>
                )[result.status] ?? result.status}
              </Badge>
            </div>
            {result.asset && (
              <>
                <div className="info-row">
                  <span className="muted">安装包</span>
                  <strong className="info-value">
                    {result.asset.name} · {size(result.asset.size)}
                  </strong>
                </div>
                <div className="info-row">
                  <span className="muted">SHA-256</span>
                  <span className="info-value mono">{result.asset.sha256}</span>
                </div>
              </>
            )}
          </div>
          {canInstall && result.asset && manifest && (
            <div className="banner" style={{ marginTop: 12 }} role="status">
              下载并校验通过后将打开中文安装程序。允许 Windows 授权后，FRP Pilot 将退出并在原目录覆盖升级，保留配置。转发会短暂中断，请先保存正在编辑的内容。
            </div>
          )}
          <div className="actions" style={{ marginTop: 12 }}>
            {result.update_available &&
              file &&
              result.asset &&
              /^[a-f0-9]{64}$/i.test(result.asset.sha256) && (
                <>
                  {canInstall && (
                    <Button kind="primary" disabled={preparing || !manifest} onClick={() => void prepare(true)}>
                      <CloudDownload size={15} />
                      {stage === "install" ? "正在打开安装程序…" : stage === "started" ? "安装程序已启动" : "立即下载并安装"}
                    </Button>
                  )}
                  <Button
                    kind={prepared || canInstall ? "" : "primary"}
                    disabled={preparing||!manifest}
                    onClick={() => void prepare()}
                  >
                    <CloudDownload size={15} />
                    {canInstall ? "仅下载安装包" : preparing
                      ? "正在下载并校验…" : prepared
                        ? "重新下载并校验"
                        : "下载并校验安装包"}
                  </Button>
                  {!manifest&&<span className="small muted" role="status">缺少官方校验清单，无法在应用内校验安装包。</span>}
                  {prepared && (
                    <a
                      className="btn primary"
                      href={
                        attachmentUrl("app-update",prepared.ticket,desktop).href
                      }
                      onClick={() => setTimeout(() => setPrepared(current => current === prepared ? null : current), 1000)}
                    >
                      <CloudDownload size={15} />
                      保存已校验安装包
                    </a>
                  )}
                  <a
                    className="btn"
                    href={file}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    官方直接下载
                  </a>
                </>
              )}
            {release && (
              <a
                className="btn"
                href={release}
                target="_blank"
                rel="noopener noreferrer"
              >
                查看官方 Release
              </a>
            )}
            {manifest && (
              <a
                className="btn"
                href={manifest}
                target="_blank"
                rel="noopener noreferrer"
              >
                查看校验清单
              </a>
            )}
          </div>
          {stage === "fetch" && (
            <div className="actions" role="status" style={{ marginTop: 10 }}>
              <span className="small muted">正在下载官方文件并校验大小与 SHA-256，可能需要几分钟。</span>
              <Button onClick={() => inFlight.current?.abort()}>取消本次更新</Button>
            </div>
          )}
          {(stage === "install" || stage === "started") && (
            <p className="small muted" role="status">文件已校验，正在交给 Windows 安装。请查看系统授权提示和安装窗口。</p>
          )}
          {prepared && (
            <p
              className="banner success"
              role="status"
              style={{ marginTop: 10 }}
            >
              文件已通过完整校验，可在链接有效期内保存。一次下载后链接失效。
            </p>
          )}
        </>
      ) : (
        <p className="small muted">
          点击检查可查看适用于当前系统的正式版安装包。
        </p>
      )}
      <p className="small muted" style={{ marginTop: 12 }}>
        {canInstall ? "选择仅下载时，可在核验后保存文件，稍后自行安装。" : "安装包校验完成后请保存并手动安装。升级期间转发会短暂中断。"}
        {" "}<a href="https://github.com/Xinghe-0203/FrpPilot/releases" target="_blank" rel="noopener noreferrer">查看所有版本（含预发行版）</a>
      </p>
      {desktop && (
        <div className="actions" style={{ marginTop: 8 }}>
          <span className="small muted">
            桌面端已校验文件保存到本地数据目录的 service/downloads。
          </span>
          <a className="btn ghost" href="./__native/data-dir">
            打开本地数据目录
          </a>
        </div>
      )}
    </Card>
  );
}
