"""Offline experiment. Build deterministic signed-file component archives from a known local debug package."""
import hashlib
import json
import sys
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

APP = "Bodhi CEF/Bodhi AI.app/Contents/"
RUNTIME = "Resources/browser-runtime/"
PARTS = {
    'cef': ('Frameworks/', 'Resources/CEF/'),
    'node': (RUNTIME + 'node/',),
    'playwright': (RUNTIME + 'node_modules/', RUNTIME + 'package.json', RUNTIME + 'package-lock.json'),
}


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def inventory(root):
    result = {}
    for path in sorted(root.rglob('*')):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError('Unexpected link or special file')
        if path.is_file():
            result[path.relative_to(root).as_posix()] = [digest(path), path.stat().st_mode & 0o7777]
    return result


def publish(source, dest, part):
    archive = dest / (part + '.zip')
    files = {}
    total = 0
    with zipfile.ZipFile(source) as package, zipfile.ZipFile(archive, 'x', zipfile.ZIP_DEFLATED, compresslevel=6) as out:
        for item in sorted(package.infolist(), key=lambda i: i.filename):
            if item.is_dir() or not item.filename.startswith(APP):
                continue
            name = item.filename[len(APP):]
            if not name.startswith(PARTS[part]):
                continue
            name = name.removeprefix(RUNTIME)
            if item.external_attr >> 28 != 8 or name in files:
                raise ValueError('Unexpected input')
            mode = (item.external_attr >> 16) & 0o777
            target = zipfile.ZipInfo(name)
            target.external_attr = (0o100000 | mode) << 16
            target.compress_type = zipfile.ZIP_DEFLATED
            h = hashlib.sha256()
            with package.open(item) as src, out.open(target, 'w') as dst:
                for block in iter(lambda: src.read(1024 * 1024), b''):
                    h.update(block)
                    dst.write(block)
                    total += len(block)
            files[name] = [h.hexdigest(), mode]
    if not files:
        raise ValueError(f'Missing component {part}')
    key = digest(archive)
    size = archive.stat().st_size
    archive.rename(dest / (key + '.zip'))
    print(part, key, flush=True)
    return dict(sha256=key, bytes=size,
                unpacked=total, files=files)


def main():
    source, dest = map(Path, sys.argv[1:])
    dest.mkdir()
    with ThreadPoolExecutor(max_workers=3) as pool:
        tasks = {part: pool.submit(publish, source, dest, part) for part in PARTS}
        parts = {k: task.result() for k, task in tasks.items()}
    (dest / 'pins.json').write_text(json.dumps(parts, sort_keys=True))


if __name__ == '__main__':
    main()
