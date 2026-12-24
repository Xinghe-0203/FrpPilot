"""Desktop-mode compiled renderer: scrolling back must not lose history on a log update.
Synthetic fixed-height rolling 300-record log, real Chromium pointer and checkbox events.
This regression is about reading position, not Windows native rendering or FRP traffic.
"""
import json
import os
import threading
from pathlib import Path

from playwright.sync_api import expect, sync_playwright
import browser_fixture as f


def main():
    if os.environ.get("EDITOR_DIST"):
        f.ROOT = Path(os.environ["EDITOR_DIST"]).resolve()
    f.desktop_mode = True
    p = dict(id="profile-1", name="阅读位置测试", enabled=False, auto_start=False,
             server_addr="127.0.0.1", server_port=7000, version="0.72.1",
             auth_method="token", protocol="tcp", proxy_count=0, proxy_types=[],
             config_toml='serverAddr="127.0.0.1"\nserverPort=7000')
    f.bump(p)
    f.profiles.append(p)

    class Handler(f.Handler):
        def route(self):
            if self.command != "GET" or not self.path.endswith("/logs"):
                return super().route()
            tick = self.server.tick
            self.server.tick += 1
            rows = [{"timestamp": 1700000000000 + 1000 * i, "level": "INFO",
                     "message": f"fixture row {i:08d}"} for i in range(tick, tick + 300)]
            data = json.dumps(rows).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    server = f.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.tick = 0
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM", "/usr/bin/chromium"),
                                         args=["--no-sandbox"])
            page = browser.new_page(viewport={"width": 1280, "height": 800})
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            page.get_by_role("button", name="运行日志", exact=True).click()
            logs = page.get_by_role("region", name="运行日志", exact=True)
            expect(logs.locator(".log-line")).to_have_count(300)
            follow = page.get_by_label("跟随最新日志", exact=True)
            follow.check()
            page.wait_for_function("""()=>{
                const e=document.querySelector('.log-box');
                return e.scrollHeight-e.clientHeight>1000 && e.scrollHeight-e.clientHeight-e.scrollTop<5}""")
            logs.hover()
            page.mouse.wheel(0, -1100)
            page.wait_for_function("""()=>{
                const e=document.querySelector('.log-box');
                return e.scrollHeight-e.clientHeight-e.scrollTop>800}""")
            first = logs.locator(".log-line").first.inner_text()
            page.get_by_role("button", name="立即刷新", exact=True).click()
            expect(logs.locator(".log-line").first).not_to_have_text(first)
            gap = logs.evaluate("e=>e.scrollHeight-e.clientHeight-e.scrollTop")
            assert gap > 600, f"user scrolled upward, new logs must not force tail (distance {gap}px)"
            follow.check()
            page.wait_for_function("""()=>{
                const e=document.querySelector('.log-box');
                return e.scrollHeight-e.clientHeight-e.scrollTop<5}""")
            print("PASS: 300-line live buffer preserves reading position; explicit follow returns to newest")
            browser.close()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
