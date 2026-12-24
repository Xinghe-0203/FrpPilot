import React, { useEffect, useState } from "react";
import { CloudDownload, Shield, RefreshCw } from "lucide-react";
import {
  api,
  ApiError,
  exportText,
  attachmentUrl,
  type PreparedUpdate,
  date,
  size,
  type Backup,
  type BackupImport,
  type AppUpdate,
} from "./api";
import { readLocalText } from "./local-import";
import { redactDiagnostic } from "./operations";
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
  active=true,
}: {
  desktop?:boolean;
  active?:boolean;
  onImported: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false),
    [reading, setReading] = useState(false),
    [notification, setNotification] = useState<Notice | null>(null),
    [backup, setBackup] = useState<Backup | null>(null),
    [preview, setPreview] = useState<BackupImport | null>(null),
    [duplicates, setDuplicates] = useState<"reject" | "rename" | "skip">("reject");
  const reader = React.useRef<AbortController | null>(null);
  const operation = React.useRef(false);
  const generation = React.useRef(0);
  const mounted = React.useRef(false);
  const approved = React.useRef<{backup:Backup; duplicates:typeof duplicates} | null>(null);
  React.useLayoutEffect(()=>{
    mounted.current=true;
    return ()=>{mounted.current=false;reader.current?.abort();generation.current++;approved.current=null;};
  },[]);
  React.useLayoutEffect(()=>{
    if(active)return;
    generation.current++;
    reader.current?.abort();reader.current=null;approved.current=null;
    // Settings tab panels remain mounted for accessibility. Discard the
    // sensitive contents on hiding; never retain a previously approved plan.
    setReading(false);setBackup(null);setPreview(null);
    if(!operation.current)setNotification(null);
  },[active]);
  function cancelRead(){
    generation.current++;
    reader.current?.abort();reader.current=null;approved.current=null;
    setReading(false);setBackup(null);setPreview(null);setNotification(null);
  }
  const download = async (redacted: boolean) => {
    if (!active || operation.current || reader.current) return;
    if (
      !redacted &&
      !window.confirm(
        "完整备份包含明文 Token、访问密钥和服务器等敏感配置。只应保存到您信任的设备，确定下载？",
      )
    ) return;
    operation.current=true;setBusy(true);
    setNotification(null);
    try {
      // Server builds backups directly: never re-upload plaintext backup content.
      await exportText("frp-pilot-" + (redacted ? "template" : "private-backup") + ".json",undefined,desktop);
      if(mounted.current)setNotification({
        kind: "success",
        text: redacted
          ? "已提交脱敏模板下载（不是完整备份）"
          : "已提交完整私有备份下载，请妥善保管",
      });
    } catch (e) {
      if(mounted.current)setNotification({ kind: "error", text: redactDiagnostic(String(e)) });
    } finally {
      operation.current=false;
      if(mounted.current)setBusy(false);
    }
  };
  const checkBackup = async (file: File) => {
    if (!active || operation.current) return;
    const g=++generation.current;
    reader.current?.abort();
    const ctrl=new AbortController();reader.current=ctrl;approved.current=null;
    setReading(true);setPreview(null);setBackup(null);setNotification(null);
    const current=()=>mounted.current&&g===generation.current&&!ctrl.signal.aborted;
    try {
      if (file.size > 16 * 1024 * 1024) throw Error("备份文件超过 16 MiB 限制");
      const text=await readLocalText(file,ctrl.signal);
      if(!current())return;
      let x:Backup;
      // JSON.parse error messages can contain the original sensitive file.
      try{x=JSON.parse(text) as Backup;}catch{throw Error("不是有效的 JSON 备份文件");}
      if (
        !x||typeof x!=="object"||
        x.schema_version !== 1 ||
        !Array.isArray(x.profiles) ||
        x.profiles.length>128 ||
        typeof x.redacted !== "boolean"
      ) throw Error("需要受支持的备份或脱敏模板（最多 128 个配置）");
      if(!current())return;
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
      if(current())setNotification({ kind: "error", text: e instanceof Error&&["备份文件超过 16 MiB 限制","不是有效的 JSON 备份文件","需要受支持的备份或脱敏模板（最多 128 个配置）","读取配置文件超时，请重试。"].includes(e.message)?e.message:"无法读取备份文件，请重新选择" });
    } finally {
      if(reader.current===ctrl)reader.current=null;
      if(current())setReading(false);
    }
  };
  const run = async (dry: boolean) => {
    if (!active || !backup || reader.current || operation.current ||
        (!dry && (!preview?.dry_run || approved.current?.backup!==backup || approved.current.duplicates!==duplicates))) return;
    if (
      !dry &&
      !window.confirm(
        "导入这些配置？新配置将禁用，不覆盖现有配置，也不会自动启动。",
      )
    ) return;
    const g=generation.current;
    approved.current=null;
    setPreview(null);operation.current=true;setBusy(true);setNotification(null);
    try {
      const v = await api<BackupImport>("/backup/import", "POST", {
        backup,
        dry_run: dry,
        duplicates,
      },undefined,undefined,(body)=>{
        if(!body||typeof body!=="object")return false;
        const result=body as BackupImport;
        return result.dry_run===dry && Array.isArray(result.imported) && Array.isArray(result.skipped) &&
          Array.isArray(result.warnings) &&
          result.imported.every(x=>x&&typeof x.name==="string")&&
          result.skipped.every(x=>x&&typeof x.name==="string"&&typeof x.reason==="string")&&
          result.warnings.every(x=>typeof x==="string");
      });
      if(!mounted.current)return;
      if(g===generation.current){
        setPreview(v);
        if(dry)approved.current={backup,duplicates};
      }
      if (!dry) {
        setBackup(null);
        // A successful mutation is not made unsuccessful by a later refresh
        // failure. Do not allow the same approved plan to be submitted again.
        const refreshed=await onImported().then(()=>true,()=>false);
        if(mounted.current)setNotification({
          kind: "success",
          text:
            "导入完成：新增 " +
            v.imported.length +
            "，跳过 " +
            v.skipped.length +
            "。" + (refreshed?"":" 刷新失败，请手动核对实际配置。"),
        });
      }
    } catch (e) {
      if(mounted.current&&(!dry||g===generation.current)){
        setPreview(null);
        // Never display arbitrary parser excerpts of the file. Unknown write
        // outcomes require reconciliation rather than re-submission.
        const uncertain=!dry&&e instanceof ApiError&&(e.status===408||e.status>=500);
        setNotification({kind:"error",text:uncertain?"本次操作结果未知，请先刷新并核对实际配置，不要重复导入。":(dry?"预演失败，请检查备份结构、配置内容和重复名称处理。":"导入未确认成功，请核对实际配置。")});
      }
    } finally {
      operation.current=false;
      if(mounted.current)setBusy(false);
    }
  };
  return (
    <Card title="备份与恢复" subtitle="本地文件导出、导入预演及重复配置处理。">
      <div className="actions">
        <Button disabled={busy||reading} onClick={() => void download(true)}>
          <CloudDownload size={15} />
          脱敏模板
        </Button>
        <Button disabled={busy||reading} onClick={() => void download(false)}>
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
                {reading?"正在读取备份…":backup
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
                approved.current=null;setPreview(null);
              }}
            >
              <option value="reject">拒绝整个导入</option>
              <option value="rename">自动重命名</option>
              <option value="skip">跳过重复配置</option>
            </select>
          </Field>
        </div>
        <div className="actions" style={{ marginTop: 14 }}>
          {reading&&<Button onClick={cancelRead}>取消读取备份</Button>}
          <Button disabled={!backup || busy || reading} onClick={() => void run(true)}>
            检查 / 预演
          </Button>
          <Button
            kind="primary"
            disabled={!backup || busy || reading || !preview?.dry_run || approved.current?.backup!==backup || approved.current.duplicates!==duplicates}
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
export function AppUpdatePanel({ desktop = false }: { desktop?: boolean }) {
  const [result, setResult] = useState<AppUpdate | null>(null),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [preparing, setPreparing] = useState(false),
    [prepared, setPrepared] = useState<
      (PreparedUpdate & { expiresAt: number }) | null
    >(null);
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
      setResult(await api<AppUpdate>("/app-update"));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const release = safeOfficialRelease(result?.release_url),
    file = safeOfficialRelease(result?.asset?.url),
    manifest = safeOfficialRelease(result?.asset?.checksums_url);
  const prepare = async () => {
    if (!result?.asset || !result.latest_version || !result.update_available || !manifest)
      return;
    setPreparing(true);
    setPrepared(null);
    setError("");
    try {
      const v = await api<PreparedUpdate>("/app-update/prepare", "POST", {
        version: result.compatible_version ?? result.latest_version,
      });
      if (
        !/^[A-Za-z0-9_-]{43}$/.test(v.ticket) ||
        v.name !== result.asset.name ||
        v.size !== result.asset.size ||
        v.sha256.toLowerCase() !== result.asset.sha256.toLowerCase() ||
        !Number.isFinite(v.expires_in_seconds) ||
        v.expires_in_seconds <= 0
      )
        throw Error("下载校验回执与官方版本信息不一致，已拒绝提供链接");
      setPrepared({
        ...v,
        expiresAt: Date.now() + v.expires_in_seconds * 1000,
      });
    } catch (e) {
      setError(String(e));
    } finally {
      setPreparing(false);
    }
  };
  return (
    <Card
      title="软件更新"
      subtitle="从官方 GitHub Releases 检查管理程序版本；与 FRP 核心更新独立。"
      action={
        <Button disabled={busy || preparing} onClick={() => void check()}>
          <RefreshCw size={15} />
          {busy ? "正在检查…" : "检查软件更新"}
        </Button>
      }
    >
      {error && <div className="banner error">{error}</div>}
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
                    up_to_date: "当前已是最新版",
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
          <div className="actions" style={{ marginTop: 12 }}>
            {result.update_available &&
              file &&
              result.asset &&
              /^[a-f0-9]{64}$/i.test(result.asset.sha256) && (
                <>
                  <Button
                    kind={prepared ? "" : "primary"}
                    disabled={preparing||!manifest}
                    onClick={() => void prepare()}
                  >
                    <CloudDownload size={15} />
                    {preparing
                      ? "正在下载并校验…"
                      : prepared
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
                      onClick={() => setTimeout(() => setPrepared(null), 1000)}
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
          {preparing && (
            <p className="small muted" role="status" style={{ marginTop: 10 }}>
              正在下载官方文件到私有临时区并校验大小与 SHA-256；可能需要几分钟。
            </p>
          )}
          {prepared && (
            <p
              className="banner success"
              role="status"
              style={{ marginTop: 10 }}
            >
              文件已通过完整校验，可在链接有效期内保存；一次下载后链接失效。
            </p>
          )}
        </>
      ) : (
        <p className="small muted">
          点击检查后显示官网的实际发布版本及可用安装包。
        </p>
      )}
      <p className="small muted" style={{ marginTop: 12 }}>
        管理服务可下载并验证官方安装包，也保留官方直接下载链接。不会自动执行安装或提升权限；请停止客户端和管理服务后手动更新。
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
