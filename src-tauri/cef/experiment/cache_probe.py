"""Use trusted local pins, test full-component transfers through loopback HTTP."""
import contextlib
import http.server
import json
import shutil
import sys
import tempfile
import threading
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath

from cache_publish import digest, inventory


@contextlib.contextmanager
def serve(feed, transfers):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            item = (feed / Path(self.path).name)
            if not item.is_file() or item.suffix != '.zip':
                self.send_error(404)
                return
            size = item.stat().st_size
            transfers.append([item.stem, size])
            self.send_response(200)
            self.send_header('Content-Length', str(size))
            self.end_headers()
            with item.open('rb') as stream:
                shutil.copyfileobj(stream, self.wfile, 1024 * 1024)
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler) as httpd:
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{httpd.server_port}'
        finally:
            httpd.shutdown()
            thread.join()


def install(cache, pin, origin):
    cache.mkdir(exist_ok=True, mode=0o700)
    key = pin['sha256']
    slot = cache / key
    if slot.is_dir() and not slot.is_symlink() and inventory(slot) == pin['files']:
        return slot
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        archive = Path(tmp) / 'transfer'
        fetch = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with fetch.open(origin + '/' + key + '.zip', timeout=30) as response, archive.open('xb') as out:
            if response.headers['Content-Length'] != str(pin['bytes']):
                raise ValueError('Size mismatch')
            shutil.copyfileobj(response, out, 1024 * 1024)
        if archive.stat().st_size != pin['bytes'] or digest(archive) != key:
            raise ValueError('Hash mismatch')
        stage = Path(tmp) / 'payload'
        stage.mkdir()
        with zipfile.ZipFile(archive) as z:
            for item in z.infolist():
                path = PurePosixPath(item.filename)
                if path.is_absolute() or '..' in path.parts or item.filename not in pin['files'] or item.external_attr >> 28 != 8:
                    raise ValueError('Invalid member')
                dest = stage / path
                dest.parent.mkdir(exist_ok=True, parents=True)
                with z.open(item) as src, dest.open('xb') as dst:
                    shutil.copyfileobj(src, dst, 1024 * 1024)
                dest.chmod((item.external_attr >> 16) & 0o777)
        if inventory(stage) != pin['files']:
            raise ValueError('Inventory mismatch')
        if slot.exists():
            slot.rename(Path(tmp) / 'quarantine')
        stage.rename(slot)
    return slot


def resolve(cache, pins, origin):
    return {k: str(install(cache, pin, origin)) for k, pin in pins.items()}


def cold(root):
    feed = root / 'feed'
    pins = json.loads((feed / 'pins.json').read_text())
    transfers = []
    with serve(feed, transfers) as origin:
        paths = resolve(root / 'cache', pins, origin)
    assert len(transfers) == 3
    report = dict(paths=paths, transfers=transfers)
    (root / 'cold.json').write_text(json.dumps(report, indent=2))
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    cold(Path(sys.argv[1]))
