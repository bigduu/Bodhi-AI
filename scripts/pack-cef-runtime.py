"""Split a complete, pre-signed arm64 Bodhi.app. Never modify the source bundle."""
import gzip
import hashlib
import json
from pathlib import Path
import plistlib
import subprocess
import sys
import tarfile
import tempfile

RUNTIME = 'Contents/Resources/browser-runtime/'


def component(name):
    # Bodhi builds the helpers, so a helper update should only change the
    # shell archive. Preserve the original signed paths inside each archive.
    if name.startswith(('Contents/Frameworks/Chromium Embedded Framework.framework/',
                        'Contents/Resources/CEF/')):
        return 'cef'
    if name.startswith(RUNTIME + 'node/'):
        return 'node'
    if name.startswith(RUNTIME + 'node_modules/') or name in (
        RUNTIME + 'package.json', RUNTIME + 'package-lock.json'
    ):
        return 'playwright'
    return 'shell'


def sha(stream):
    h = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1 << 20), b''):
        h.update(chunk)
    return h.hexdigest()


def pack(app, feed):
    subprocess.run(['/usr/bin/codesign', '--verify', '--strict', '--deep', app], check=True)
    ident = plistlib.loads((app / 'Contents/Info.plist').read_bytes())['CFBundleIdentifier']
    receipt = json.loads((app / RUNTIME / 'receipt.json').read_bytes())
    if receipt.get('engine') != 'cef' or receipt.get('target') != 'aarch64-apple-darwin':
        raise ValueError('Expected a native arm64 CEF desktop')
    groups = {k: [] for k in ['cef', 'node', 'playwright', 'shell']}
    for path in sorted(app.rglob('*')):
        name = path.relative_to(app).as_posix()
        if path.is_symlink() or 'headless-shell' in name or name.startswith(RUNTIME + 'chromium'):
            raise ValueError('Unexpected bundle entry: ' + name)
        if path.is_dir():
            continue
        if not path.is_file() or not name.startswith('Contents/'):
            raise ValueError('Unexpected file type or location')
        groups[component(name)].append(name)
    # The enclosing bundle can have a valid signature even if a later
    # signing pass changed Node after the shell embedded its receipt.
    if 'nodeArchiveSha256' in receipt:
        lock = json.loads(Path(__file__).with_name('browser-runtime.lock.json').read_bytes())
        node = lock['targets'][receipt['target']]
        with (app / RUNTIME / 'node/node').open('rb') as f:
            if (receipt['nodeArchiveSha256'] != node['nodeSha256']
                    or sha(f) != node['nodeExecutableSha256']):
                raise ValueError('Sealed Node differs from the pinned upstream executable')
    feed.mkdir(parents=True, exist_ok=True)
    manifest = dict(schema=1, identifier=ident, parts={})
    for key, names in groups.items():
        if not names:
            raise ValueError('Missing component ' + key)
        files = {}
        with tempfile.TemporaryDirectory(dir=feed) as stage:
            archive = Path(stage) / 'payload'
            with archive.open('wb') as raw, gzip.GzipFile(filename='', fileobj=raw, mode='wb', mtime=0, compresslevel=6) as gz, tarfile.open(fileobj=gz, mode='w|') as tar:
                for name in names:
                    path = app / name
                    info = tarfile.TarInfo(name)
                    info.mode = path.stat().st_mode & 0o777
                    info.size = path.stat().st_size
                    with path.open('rb') as f:
                        files[name] = [sha(f), info.mode]
                        f.seek(0)
                        tar.addfile(info, f)
            with archive.open('rb') as f:
                digest = sha(f)
            part = dict(sha256=digest, size=archive.stat().st_size, files=files)
            manifest['parts'][key] = part
            archive.replace(feed / (digest + '.tar.gz'))
            print(key, part['size'], digest)
    data = json.dumps(manifest, sort_keys=True, separators=(',', ':')).encode()
    digest = hashlib.sha256(data).hexdigest()
    (feed / (digest + '.json')).write_bytes(data)
    print('BODHI_CEF_MANIFEST_SHA256=' + digest)


if __name__ == '__main__':
    pack(*map(Path, sys.argv[1:]))
