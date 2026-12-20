"""Conformance test with real sandboxed Chromium, synthetic consent and a disposable APFS disk."""
import argparse
import base64
import hashlib
import http.server
import json
import os
from pathlib import Path
import plistlib
import secrets
import select
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import uuid


PROFILE = secrets.token_hex(32)


class Page(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send_response(200)
        if self.path == "/test.txt":
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Disposition", 'attachment; filename="test.txt"')
            self.send_header("Content-Length", "5")
            self.end_headers()
            self.wfile.write(b"plain")
            return
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        receipt = "present" if "test=apple" in self.headers.get("Cookie", "") else "empty"
        self.wfile.write(('''<!doctype html><title>Test</title><main>''' + receipt + '''</main>
          <input aria-label="Title" id="draft" oninput="document.querySelector('main').innerText=this.value">
          <input type="password" id="secret">
          <textarea id="notes"></textarea><div contenteditable id="rich">中文</div>
          <button onclick="alert('Confirmed')">Show</button>
          <select><option value="1">A</option><option value="2">B</option></select>
          <input type="file" id="upload" onchange="document.querySelector('main').innerText=this.files[0].name">
          <a href="/test.txt">Get</a>''').encode())


def stage_extension(root):
    files = {"manifest.json": json.dumps(dict(manifest_version=3, name="Badge", version="1",
        content_scripts=[dict(matches=["http://127.0.0.1/*"], js=["main.js"])] )).encode(),
        "main.js": b"document.body.append('extension-loaded')"}
    digest = hashlib.sha256()
    for name in sorted(files):
        for field in [name.encode(), files[name]]:
            digest.update(len(field).to_bytes(8, 'big'))
            digest.update(field)
    path = root / (".pending-" + digest.hexdigest())
    path.mkdir(mode=0o700)
    for name, data in files.items():
        (path/name).write_bytes(data)
        (path/name).chmod(0o600)
    return digest.hexdigest()


def run(opts, root, point, ext, url, cycle, password):
    control = root/'browser-profiles'/PROFILE
    marker = control/'.bamboo-profile-launch-active-v1'
    generation, attempt = str(uuid.uuid4()), str(uuid.uuid4())
    info = plistlib.loads(subprocess.check_output(['diskutil', 'info', '-plist', point],timeout=10))
    token = secrets.token_hex(32)
    private = Path('/tmp/bamboo-'+uuid.uuid4().hex)
    private.mkdir(mode=0o700)
    endpoint = str(private/'browser.sock')
    env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', HOME=str(point/'home'), TMPDIR=str(point/'tmp/job'),
        BAMBOO_BROWSER_DOWNLOAD_ROOT=str(point/'tmp/job'), BAMBOO_BROWSER_STORAGE_DATA_ROOT=str(root),
        BAMBOO_BROWSER_PROFILE_DIR=str(point/'profiles'/PROFILE),BAMBOO_BROWSER_PROFILE_CONTROL_DIR=str(control),
        BAMBOO_BROWSER_STORAGE_VOLUME_UUID=info['VolumeUUID'], BAMBOO_BROWSER_HOST_PROTOCOL='2',
        BAMBOO_BROWSER_EXECUTABLE=str(opts.chromium.resolve()), BAMBOO_NATIVE_EXTENSIONS=str(ext),
        BAMBOO_BROWSER_LAUNCH_ATTEMPT=attempt,BAMBOO_NATIVE_BROWSER_SOCKET=endpoint,BAMBOO_NATIVE_BROWSER_TOKEN=token)
    if cycle == -1:
        env["FIXTURE_KEYCHAIN_LOCKED"] = "1"
    child = subprocess.Popen([opts.host.resolve()],stdin=subprocess.PIPE,stdout=subprocess.PIPE,env=env,
        start_new_session=True,cwd=point/'tmp/job',bufsize=0)
    child.stdin.write(password)
    pending = bytearray()
    def receive():
        while b'\n' not in pending:
            assert select.select([child.stdout],[],[],32)[0], "host timed out"
            block = os.read(child.stdout.fileno(), 65536)
            assert block, ("host exited",child.wait(timeout=5))
            pending.extend(block)
        line, _, tail = pending.partition(b'\n')
        pending[:] = tail
        return line.decode()
    def send(message, prefix=''):
        child.stdin.write((prefix+json.dumps(message)+'\n').encode())
    owner = {}
    serial = 0
    frames = []
    def call(action, expected=None, **params):
        nonlocal serial
        serial += 1
        print('command',action,flush=True)
        send(dict(owner,id=serial,action=action,args=params))
        while True:
            reply = json.loads(receive())
            if reply.get('event'):
                if reply['event'] == 'frame':
                    frames.append(reply)
                continue
            assert reply['id'] == serial and reply.get('code') == expected, (action,reply.get('code'),expected)
            return reply.get('result')
    def manage(action, **kw):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(6)
            sock.connect(endpoint)
            message = dict(credentials, action=action)
            message.update(kw)
            sock.sendall(json.dumps(message).encode()+b'\n')
            return json.loads(sock.makefile('rb').readline())
    def open_chat(mode, name):
        owner.update(scope_id=secrets.token_hex(12),scope_generation=secrets.token_hex(12))
        blank = call("scope_open",managed_session_id=name,profile_mode=mode)
        return call('navigate',url=url,expected_epoch=blank['page_epoch'])
    try:
        if cycle < 0:
            assert child.wait(timeout=15) == 74
            assert not child.stdout.read()
            assert not marker.exists()
            assert (point/'profiles'/PROFILE/'native-v1').exists() == (cycle == -2)
            assert (point/'home/Library/Keychains/login.keychain-db').exists() == (cycle == -2)
            print("PASS unavailable or incorrect credential refused before admission", cycle,flush=True)
            return
        prefix = 'BAMBOO_BROWSER_LAUNCH_V1 '
        assert json.loads(receive().removeprefix(prefix))['attempt_id'] == attempt
        marker.write_text("BAMBOO_BROWSER_LAUNCH_V1\n"+generation+"\n")
        marker.chmod(0o600)
        send(dict(kind="bamboo_browser_launch_grant",version=1,attempt_id=attempt,launch_generation=generation),prefix)
        host = call('runtime_state')
        owner.update(version=2,host_generation=host['host_generation'])
        state = open_chat('shared','local')
        credentials = dict(session_id="local",token=token,active_tab_id=state["active_tab_id"],
            page_epoch=state["page_epoch"],url=url)
        epoch = state['page_epoch']
        assert manage('list', token='0'*64)['code'] == 'forbidden'
        assert manage('list', page_epoch=0)['code'] == 'stale'
        installed = manage('list')
        assert installed['ok'], installed
        time.sleep(.6)
        dom = call('dom')
        loaded = cycle == 1
        assert ('extension-loaded' in dom['snapshot']) == loaded, (cycle,dom['snapshot'])
        assert bool(installed['extensions']) == loaded
        # The fixture observes the request on a fresh browser process. A
        # successful import receipt alone does not establish persistence.
        assert ("present" in dom['snapshot']) == (cycle > 0), (cycle, "cookie receipt")
        if cycle == 0:
            assert manage('import',cookies=[dict(name="test",value="apple",domain="example.org")])['ok'] is False
            assert manage('import',cookies=[dict(name="test",value="apple",domain="127.0.0.1",
                                                  expires=int(time.time())+3600)]) == {'ok':True,'count':1}
            ext_id = stage_extension(ext)
            result = manage('install',extension_id=ext_id)
            assert result.get('restart') and result['extensions'][0]['id'] == ext_id, result
            epoch = call('history',direction='reload',expected_epoch=epoch)['page_epoch']
            assert manage('list')['code'] == 'stale'
            assert "present" in call("dom")["snapshot"]
            shared = owner.copy()
            clean = open_chat('clean','guest')
            assert "empty" in call("dom")["snapshot"]
            assert manage("list",session_id="guest",active_tab_id=clean["active_tab_id"],page_epoch=clean["page_epoch"])['code'] == 'forbidden'
            guest = dict(session_id="guest", active_tab_id=clean["active_tab_id"], page_epoch=clean["page_epoch"])
            call("fill_selector",target=dict(kind="label",value="Title"),text="访客",expected_epoch=guest["page_epoch"])
            call("input",kind="key",key="Meta+a",expected_epoch=guest["page_epoch"])
            assert manage("copy",**guest) == dict(ok=True,text="访客")
            assert not manage("copy",**dict(guest,page_epoch=0))["ok"]
            call('scope_close')
            assert not manage("copy",**guest)["ok"]
            owner.update(shared)
            call('viewport', 'stale_epoch', expected_epoch=0, width=900,height=600)
            epoch = call('viewport',expected_epoch=epoch,width=900,height=600)['page_epoch']
            call('frame_request')
            assert frames and base64.b64decode(frames[-1]['data']).startswith(b'\xff\xd8')
            assert call('eval',expected_epoch=epoch,expected_url=url,code="({title:document.title,n:1})")['value'] == {'title':'Test','n':1}
            credentials.update(page_epoch=epoch)
            def js(code):
                return call("eval",expected_epoch=epoch,expected_url=url,code=code)["value"]
            def edit(**kv):
                return call("input",expected_epoch=epoch,**kv)
            def rect(result):
                r = result["text_caret"]
                assert set(r) == {"x","y","height"} and 0 <= r["x"] < 900 and 0 <= r["y"] < 600 and r["height"] > 0
                return r
            assert "text_caret" not in call("state")
            assert js("draft.focus();document.activeElement.id") == "draft"
            start = rect(call("state"))
            end = rect(edit(kind="type",text="你好 Lotus"))
            assert end["x"] > start["x"] + 15 and abs(end["y"] - start["y"]) < 6
            assert manage("copy") == dict(ok=True,text="")
            edit(kind="key",key="Shift+ArrowLeft")
            assert manage("copy") == dict(ok=True,text="s")
            edit(kind="key",key="Meta+a")
            assert manage("copy") == dict(ok=True,text="你好 Lotus")
            assert not manage("copy",token='0'*64)["ok"]
            assert not manage("copy",url=url+"wrong")["ok"]
            edit(kind="type",text="粘贴")
            assert js("draft.value") == "粘贴"
            assert js("secret.value='example';secret.focus();secret.select();document.activeElement.id") == "secret"
            assert not manage("copy")["ok"]
            assert js("notes.focus();document.activeElement.id") == "notes"
            line = rect(edit(kind="type",text="一"))
            assert rect(edit(kind="type",text="\n二"))["y"] > line["y"]
            edit(kind="key",key="Meta+a")
            assert manage("copy") == dict(ok=True,text="一\n二")
            assert js("rich.focus();document.activeElement.id") == "rich"
            rect(edit(kind="key",key="End"))
            edit(kind="key",key="Meta+a")
            assert manage("copy") == dict(ok=True,text="中文")
            assert js("rich.blur();document.activeElement.tagName") == "BODY"
            assert "text_caret" not in call("state")
            call('fill_selector',target=dict(kind='label',value='Title'),text="worked",expected_epoch=epoch)
            assert "worked" in call("dom")['snapshot']
            assert call('select_option',selector="select",values=["2"],expected_epoch=epoch)['selected_values']==["2"]
            call("set_file_input",selector="#upload",filename="safe.txt",mime_type="text/plain",data_base64="YQ==",expected_epoch=epoch)
            assert "safe.txt" in call("dom")['snapshot']
            call("click_selector",selector="button",expected_epoch=epoch)
            dialog = call("state")["pending_dialog"]
            call("dialog_respond",dialog_id=dialog['dialog_id'],accept=True,expected_epoch=epoch)
            assert not call('state').get("pending_dialog")
            downloaded = call('download',selector='a',expected_epoch=epoch)
            assert downloaded['byte_count'] == 5 and base64.b64decode(downloaded["data_base64"]) == b'plain'
            tab = call('tab_create',expected_epoch=epoch)
            back = call('tab_close',tab_id=tab['active_tab_id'], expected_epoch=tab['page_epoch'])
            assert back['active_tab_id'] == state['active_tab_id']
            assert base64.b64decode(call("screenshot")['data']).startswith(b'\xff\xd8')
        if loaded:
            result = manage("remove",extension_id=installed['extensions'][0]['id'])
            assert result.get("restart") and result["extensions"] == [], result
        call("scope_close")
        child.stdin.close()
        assert child.wait(timeout=36) == 0
        browser_pid = int((private/'test-browser-pid').read_text())
        assert marker.read_text().endswith(f"BAMBOO_BROWSER_CLOSED_V1\n{browser_pid}\n")
        marker.unlink()  # Match Bamboo accepting a verified close receipt.
        assert not Path(endpoint).exists()
        assert not (private/"vault.sock").exists()
        print("PASS browser cycle",cycle,"extension active",loaded,flush=True)
    finally:
        if child.poll() is None:
            child.stdin.close()
            try: child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid,9)
                child.wait(timeout=3)
        shutil.rmtree(private,ignore_errors=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('host', type=Path)
    p.add_argument('chromium', type=Path)
    opts = p.parse_args()
    root = Path(tempfile.mkdtemp(dir="/private/tmp",prefix="bamboo-native-test."))
    ext = root/'BrowserExtensions'
    provider = http.server.ThreadingHTTPServer(('127.0.0.1',0),Page)
    threading.Thread(target=provider.serve_forever,daemon=True).start()
    point = root/'browser-storage-v1/mounted'
    image = point.parent/'account.dmg'
    try:
        # Keep peer PID and executable checks identical to the application.
        source = Path(__file__).resolve().parent
        binaries = root/'test-bin'
        binaries.mkdir(mode=0o700)
        shutil.copy2(opts.host, binaries/'browser-host')
        opts.host = binaries/'host'
        subprocess.run(['swiftc','-warnings-as-errors','-D','BAMBOO_NATIVE',
                        source/'VaultChannel.swift',source/'browser-host/VaultClient.swift',
                        source/'browser-tests/launcher/main.swift','-o',opts.host],check=True,timeout=120)
        shutil.copy2(opts.host, binaries/'bamboo')
        password = secrets.token_bytes(32)
        for folder in [point.parent,ext,root/'browser-profiles'/PROFILE]:
            folder.mkdir(parents=True,mode=0o700)
        subprocess.run(['hdiutil','create','-size','512m','-type','UDIF','-fs','APFS','-fsargs','-q 402653184',
                        '-volname','BambooTest_'+secrets.token_hex(6),image],timeout=45,check=True)
        subprocess.run(['hdiutil','attach','-nobrowse','-mountpoint',point,image],check=True,timeout=30)
        assert point.is_mount()
        point.chmod(0o700)
        for folder in ['home','cache','data','config','tmp/job','profiles/'+PROFILE]:
            (point/folder).mkdir(parents=True,mode=0o700)
        for cycle in range(-1,3):
            if cycle == 1:
                subprocess.run(['hdiutil','detach',point],check=True,timeout=30)
                subprocess.run(['hdiutil','attach','-nobrowse','-mountpoint',point,image],check=True,timeout=30)
                assert point.is_mount()
                run(opts,root,point,ext,f"http://127.0.0.1:{provider.server_port}/",-2,secrets.token_bytes(32))
            run(opts,root,point,ext,f"http://127.0.0.1:{provider.server_port}/",cycle,password)
    finally:
        provider.shutdown()
        provider.server_close()
        if point.is_mount():
            for i in range(5):
                if not point.is_mount() or subprocess.run(['hdiutil','detach',point],timeout=30).returncode==0:
                    break
                time.sleep(2)
            assert not point.is_mount(),point
        if not point.is_mount():
            shutil.rmtree(root)


if __name__ == "__main__":
    main()
