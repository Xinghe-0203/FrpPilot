"""Render bundled native startup settings with synthetic platform state.
This fixture does not register, start or stop any real OS task.
"""
import os
import threading
from pathlib import Path
from http.server import ThreadingHTTPServer,SimpleHTTPRequestHandler
from playwright.sync_api import sync_playwright,expect
root=Path(__file__).resolve().parents[2]/"desktop"/"startup"
class Handler(SimpleHTTPRequestHandler):
 def __init__(self,*a,**kw):super().__init__(*a,directory=str(root),**kw)
 def log_message(self,*a):pass
server=ThreadingHTTPServer(("127.0.0.1",0),Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
try:
 with sync_playwright() as p:
  b=p.chromium.launch(executable_path=os.environ.get("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"]);page=b.new_page(viewport={"width":720,"height":650})
  page.goto(f"http://127.0.0.1:{server.server_port}/preferences.html")
  expect(page.get_by_role("heading",name="系统启动设置")).to_be_visible()
  expect(page.get_by_role("heading",name="开机启动（登录前）")).not_to_be_visible()
  expect(page.get_by_role("link",name="启用登录自启")).to_have_attribute("href","./preferences-enable")
  expect(page.get_by_role("link",name="关闭登录自启")).to_have_attribute("href","./preferences-disable")
  # Simulated missing task: expose safe manual enrollment instructions,
  # but not the activation action even after expanding consent.
  page.evaluate("""() => {
   document.getElementById('startup-state').textContent='测试：登录自启未登记';
   document.getElementById('boot-panel').hidden=false;
   document.getElementById('boot-state').textContent='测试：尚需管理员登记';
   document.getElementById('boot-facts').hidden=false;
   document.getElementById('boot-enrollment-note').hidden=false;
   document.getElementById('boot-enable').hidden=true;
  }""")
  expect(page.get_by_role("heading",name="开机启动（登录前）")).to_be_visible()
  expect(page.get_by_text("首次登记（安全操作）",exact=False)).to_be_visible()
  expect(page.get_by_role("link",name="确认并启用开机任务")).not_to_be_visible()
  page.get_by_text("启用前：权限与运行说明",exact=True).click()
  expect(page.get_by_role("link",name="确认并启用开机任务")).not_to_be_visible()
  page.set_viewport_size({"width":380,"height":700})
  assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
  # Simulate a verified disabled enrollment; still require explicit consent.
  page.evaluate("""() => {
   document.getElementById('boot-state').textContent='测试：任务已登记';
   document.getElementById('boot-registration').textContent='测试：已登记';
   document.getElementById('boot-runtime').textContent='测试：未运行';
   document.getElementById('boot-last-result').textContent='测试：已验证';
   document.getElementById('boot-result').textContent='测试：检查登记通过（不是实机状态）';
   document.getElementById('boot-enrollment-note').hidden=true;
   document.getElementById('boot-enable').hidden=false;
   document.getElementById('boot-consent').open=false;
  }""")
  expect(page.get_by_role("link",name="确认并启用开机任务")).not_to_be_visible()
  page.get_by_text("启用前：权限与运行说明",exact=True).click()
  expect(page.get_by_role("link",name="确认并启用开机任务")).to_be_visible()
  for name,path in [("确认并启用开机任务","enable"),("立即启动后台","start"),("停止当前后台","stop"),("关闭开机任务","disable"),("刷新状态","refresh")]:
   expect(page.get_by_role("link",name=name)).to_have_attribute("href",f"./preferences-boot-{path}")
  assert page.get_by_text("启用前：权限与运行说明",exact=True).is_visible()
  assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
  page.emulate_media(color_scheme="dark")
  assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
  page.set_viewport_size({"width":380,"height":700})
  assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
  page.evaluate("document.getElementById('boot-panel').hidden=true;document.getElementById('boot-unavailable').hidden=false")
  expect(page.get_by_text("当前系统不提供 Windows 登录前计划任务",exact=False)).to_be_visible()
  expect(page.get_by_role("link",name="立即启动后台")).not_to_be_visible()
  print("PASS actual bundled HTML/CSS rendering, synthetic native status fixture, explicit boot consent disclosure, local routes, narrow viewport and Linux unavailable. No real Windows registration simulated as true.")
  b.close()
finally:server.shutdown()
