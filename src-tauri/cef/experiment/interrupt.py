"""End-to-end test with two signed fixture apps and a private HTTP server."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import fcntl
import os
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import time


def run(exe, feed, first, second, legacy):
    feed = Path(feed)
    log = []
    slow = threading.Event()
    slow.set()

    class Source(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if not re.fullmatch(r'/[0-9a-f]{64}\.tar\.gz', self.path):
                return self.send_error(404)
            path = feed / self.path[1:]
            length = path.stat().st_size
            r = self.headers.get('Range')
            start, end = 0, length - 1
            if r:
                region = re.fullmatch(r'bytes=(\d+)-(\d*)', r)
                start, end = int(region[1]), int(region[2] or end)
            log.append((path.name, start, end))
            self.send_response(206 if r else 200)
            if r:
                self.send_header('Content-Range', f'bytes {start}-{end}/{length}')
            self.send_header('Content-Length', str(end-start+1))
            self.send_header('Accept-Ranges', 'bytes')
            self.end_headers()
            try:
                with path.open('rb') as f:
                    f.seek(start)
                    while f.tell() <= end:
                        self.wfile.write(f.read(min(65536, end+1-f.tell())))
                        if slow.is_set():
                            time.sleep(0.01)
            except (ConnectionError, BrokenPipeError):
                pass

    server = ThreadingHTTPServer(('127.0.0.1', 0), Source)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    origin = f'http://127.0.0.1:{server.server_port}'
    with tempfile.TemporaryDirectory(dir=feed.parent) as temp:
        root = Path(temp)
        app = root / 'Bodhi AI.app'
        def command(pin, url=origin):
            return [exe, root, feed / (pin+'.json'), url, legacy, pin]
        def identity():
            return hashlib.sha256((app / 'Contents/Info.plist').read_bytes()).hexdigest()
        def check(pin, url=origin):
            subprocess.run(command(pin, url), timeout=300, check=True)
            assert not (app / 'Contents/Resources/browser-runtime/chromium').exists()
        manifest = json.loads((feed / (first+'.json')).read_text())
        update = json.loads((feed / (second+'.json')).read_text())
        for name in ('cef', 'node', 'playwright'):
            assert manifest['parts'][name] == update['parts'][name], name
        for version in (manifest, update):
            parts = version['parts']
            helper = 'Contents/Frameworks/bodhi Helper'
            assert not any(f.startswith(helper) for f in parts['cef']['files'])
            assert sum(f.startswith(helper) and '/Contents/MacOS/' in f
                       for f in parts['shell']['files']) == 5
        cef = manifest['parts']['cef']['sha256']
        proc = subprocess.Popen(command(first))
        try:
            until = time.monotonic()+40
            while time.monotonic() < until and proc.poll() is None:
                part = next((p for p in (root / '.runtime').glob('*.part') if p.stat().st_size > 2*1024*1024), None)
                if part:
                    break
                time.sleep(0.025)
            else:
                raise AssertionError('no partial archive')
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
        offset = part.stat().st_size
        assert not app.exists()
        slow.clear()
        time.sleep(0.2)
        log.clear()
        print('interrupted at', offset)
        check(first)
        resumed = [s for h,s,_ in log if h == cef + '.tar.gz']
        print('CEF resume starts', sorted(resumed))
        assert min(resumed)==offset
        before=identity()
        log.clear()
        fd = os.open(app, os.O_RDONLY)
        try:
            fcntl.flock(fd, fcntl.LOCK_SH)
            blocked = subprocess.run(command(second), capture_output=True, timeout=20)
            assert blocked.returncode and b"Quit Bodhi" in blocked.stderr
            assert identity()==before and not log
            print("Busy app update refused")
        finally:
            os.close(fd)
        check(second)
        print('upgrade requests', log)
        assert identity()!=before and log
        assert {name for name,_,_ in log} == {update['parts']['shell']['sha256'] + '.tar.gz'}
        log.clear()
        server.shutdown()
        server.server_close()
        check(second)
        check(second, '--rollback')
        assert identity()==before and not log
        bad=command(first)
        bad[-1]='0'*64
        assert subprocess.run(bad).returncode!=0 and identity()==before
        print('PASS restart, verified assembly, upgrade, offline reuse, rollback, bad pin rejection')


if __name__ == '__main__':
    run(*sys.argv[1:])
