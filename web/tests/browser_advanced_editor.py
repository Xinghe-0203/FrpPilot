"""Exercise production-built editor against a local contract fixture, and pass the exact
UI-generated TOML to the official native frpc verify when FRPC_VERIFY is supplied.
No real server is contacted; all credentials and domains are disposable fixture values.
"""
import os, re, pathlib, subprocess, sys, tempfile, threading, tomllib
from http.server import ThreadingHTTPServer
from playwright.sync_api import sync_playwright, expect
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from browser_fixture import Handler, profiles

server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
try:
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path=os.getenv("CHROMIUM", "/usr/bin/chromium"), args=["--no-sandbox"])
        page = browser.new_page(viewport={"width":1440,"height":960})
        page.set_default_timeout(7000)
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(f"http://127.0.0.1:{server.server_port}/apps/pilot/")
        page.get_by_role("button", name="新建连接").first.click()
        page.get_by_label("配置名称", exact=True).fill("Advanced config fixture")
        page.get_by_role("combobox",name="FRP 客户端版本",exact=True).select_option("0.72.1")
        page.get_by_role("button",name="原始 TOML",exact=True).click()
        page.get_by_label("原始 frpc.toml").fill('serverAddr = "127.0.0.1"\nserverPort = 7000\n[metadatas]\ncustom = "unchanged"\n[transport]\nprotocol = "tcp"\n[transport.quic]\nkeepalivePeriod = 10\n')
        page.get_by_role("button",name="结构化编辑",exact=True).click()
        page.get_by_text("高级传输与连接参数", exact=True).click()
        page.get_by_label("FRP 内部协议版本").select_option("v2")
        page.get_by_label("传输协议").select_option("wss")
        page.get_by_label("服务器连接超时 (秒)").fill("17")
        page.get_by_label("TCP 多路复用").select_option("true")
        page.get_by_label("心跳间隔 (秒)").fill("-1")
        page.get_by_label("心跳超时 (秒)").fill("90")
        page.get_by_label("NAT STUN 服务器").fill("stun.example.com:3478")
        page.get_by_role("button",name="添加",exact=True).click()
        page.get_by_label("名称",exact=True).fill("http-route")
        page.get_by_label("类型").first.select_option("http")
        page.get_by_label("域名（逗号分隔）").fill("a.example.com,b.example.com")
        page.get_by_text("高级隧道参数",exact=True).click()
        page.get_by_label("HTTP 路径（逗号分隔）").fill("/app,/api")
        page.get_by_label("HTTP 认证用户名").fill("demo")
        page.get_by_label("HTTP 认证密码").fill("synthetic-secret")
        page.get_by_label("Host 请求头改写").fill("local.example.com")
        page.get_by_label("本地服务健康检查").select_option("http")
        page.get_by_label("健康检查路径").fill("/health")
        page.get_by_label("检查超时 (秒)").fill("4")
        page.get_by_role("textbox",name=re.compile("^负载均衡组 ")).fill("fixture")
        page.get_by_label("负载均衡组密钥").fill("fixture-only")
        page.get_by_role("button",name="添加访问者",exact=True).click()
        page.get_by_label("访问者名称").fill("fallback")
        page.get_by_label("服务代理名称").fill("server-proxy")
        page.get_by_label("访问密钥").fill("synthetic-secret")
        page.get_by_label("监听端口").fill("-1")
        page.get_by_role("button",name="添加访问者",exact=True).click()
        page.get_by_label("访问者名称").last.fill("xtcp-visitor")
        page.get_by_label("访问者类型").last.select_option("xtcp")
        page.get_by_label("服务代理名称").last.fill("xtcp-proxy")
        page.get_by_label("访问密钥").last.fill("synthetic-secret")
        page.get_by_text("高级访问者参数",exact=True).last.click()
        page.get_by_label("远端代理所属用户").last.fill("user")
        page.get_by_label("访问者传输加密").last.select_option("true")
        page.get_by_label("XTCP 底层协议").select_option("kcp")
        page.get_by_label("保持打洞隧道连接").select_option("true")
        page.get_by_label("回退访问者名称").fill("fallback")
        page.get_by_label("回退超时 (毫秒)").fill("500")
        page.get_by_role("button",name="保存配置",exact=True).click()
        expect(page.get_by_text("连接配置已保存")).to_be_visible()
        raw = profiles[-1]["config_toml"]
        config = tomllib.loads(raw)
        assert config["metadatas"]["custom"] == "unchanged"
        assert config["transport"]["quic"]["keepalivePeriod"] == 10
        assert config["transport"]["wireProtocol"] == "v2"
        assert config["transport"]["protocol"] == "wss"
        assert config["transport"]["dialServerTimeout"] == 17
        assert config["transport"]["heartbeatInterval"] == -1
        assert config["natHoleStunServer"] == "stun.example.com:3478"
        proxy = config["proxies"][0]
        assert proxy["customDomains"] == ["a.example.com","b.example.com"]
        assert proxy["locations"] == ["/app","/api"]
        assert proxy["httpPassword"] == "synthetic-secret"
        assert proxy["healthCheck"] == {"type":"http","path":"/health","timeoutSeconds":4}
        assert proxy["loadBalancer"] == {"group":"fixture","groupKey":"fixture-only"}
        assert config["visitors"][0]["bindPort"] == -1
        visitor = config["visitors"][1]
        assert visitor["serverUser"]=="user" and visitor["transport"]["useEncryption"]
        assert visitor["protocol"]=="kcp" and visitor["keepTunnelOpen"] is True
        assert visitor["fallbackTo"]=="fallback" and visitor["fallbackTimeoutMs"]==500
        assert not errors, errors
        binary=os.getenv("FRPC_VERIFY")
        if binary:
            with tempfile.TemporaryDirectory(prefix="frp-editor-verify-") as temp:
                file=pathlib.Path(temp)/"frpc.toml"
                file.write_text(raw)
                subprocess.run([binary,"verify","-c",str(file)],check=True)
            print("PASS official frpc verifies exact UI-generated advanced TOML")
        else:
            print("SKIP official frpc verify (FRPC_VERIFY was not set)")
        browser.close()
        print("PASS production-built editor advanced form and TOML roundtrip")
finally:
    server.shutdown()
    server.server_close()
