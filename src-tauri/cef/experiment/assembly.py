"""Local macOS split-signature experiment with trusted fixtures only."""
import ctypes
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from cache_probe import resolve, serve
from cache_publish import inventory, digest


def clone(src, dest):
    # clonefile has no full-copy fallback. Both paths must share an APFS volume.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.clonefile(os.fsencode(src), os.fsencode(dest), 0) != 0:
        raise OSError(ctypes.get_errno(), 'clonefile failed', str(src))


def verify(app):
    subprocess.run(['codesign', '--verify', '--deep', '--strict', app], check=True)


def add_engine(contents, cef):
    clone(cef / 'Frameworks', contents / 'Frameworks')
    (contents / 'Resources').mkdir(exist_ok=True)
    clone(cef / 'Resources/CEF', contents / 'Resources/CEF')


def experiment(source, directory, output):
    pins = json.loads((directory / 'feed/pins.json').read_text())
    transfers = []
    report = {}
    with serve(directory / 'feed', transfers) as origin:
        for revision in ('1', '2'):
            slots = resolve(directory / 'cache', pins, origin)
            assert transfers == []
            engine = Path(slots['cef'])
            assert not (source / 'Contents/Frameworks').exists()
            with tempfile.TemporaryDirectory(dir=output) as temp:
                tmp = Path(temp)
                # Simulated publisher signs complete fixture before splitting.
                producer = tmp / 'Publisher.app'
                shutil.copytree(source, producer)
                contents = producer / 'Contents'
                info = contents / 'Info.plist'
                props = plistlib.loads(info.read_bytes())
                props['CFBundleVersion'] = revision
                info.write_bytes(plistlib.dumps(props))
                add_engine(contents, engine)
                entitlements = Path(__file__).resolve().parents[1] / 'adhoc.plist'
                subprocess.run(['codesign','--force','--options','runtime','--entitlements',
                                entitlements,'-s','-',producer],check=True)
                verify(producer)
                full = inventory(producer)
                # Only the shell changes. Neither runtime nor a private signing key
                # is delivered in the shell archive.
                shutil.rmtree(contents / 'Frameworks')
                shutil.rmtree(contents / 'Resources/CEF')
                archive = shutil.make_archive(str(tmp / 'shell'), 'zip', producer)
                # Simulated client restores contents, never re-signs the app.
                target = tmp / 'Bodhi.app'
                subprocess.run(['ditto','-xk',archive,target], check=True)
                add_engine(target / 'Contents',engine)
                assert inventory(target) == full
                verify(target)
                assert not any('headless-shell' in name for name in full)
                dest = output / ('Bodhi-' + revision + '.app')
                if dest.exists():
                    raise FileExistsError(dest)
                target.rename(dest)
                report[revision] = dict(shell_hash=digest(Path(archive)),
                    cef=pins['cef']['sha256'], runtime_requests=len(transfers),
                    unchanged_signature=True, apfs_clone=True, headless=False)
    assert report['1']['shell_hash'] != report['2']['shell_hash']
    print(json.dumps(report,indent=2))


if __name__ == '__main__':
    experiment(*map(Path,sys.argv[1:]))
