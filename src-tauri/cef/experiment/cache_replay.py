"""Exercise cross-host reuse, offline opening, old split migration and damage handling."""
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from cache_publish import digest, inventory
from cache_probe import resolve, serve


def replay(root, old, new, runtime):
    feed = root / 'feed'
    pins = json.loads((feed / 'pins.json').read_text())
    cold = json.loads((root / 'cold.json').read_text())
    paths = {key: Path(directory) for key, directory in cold['paths'].items()}
    report = {'cold': cold['transfers']}
    assert sorted(cold['transfers']) == sorted([p['sha256'], p['bytes']] for p in pins.values())

    # Host is part of Bamboo for this test. Its hash does not enter the three runtime pins.
    def launch_cache(directory, host, origin):
        opened = resolve(directory, pins, origin)
        node = Path(opened['node']) / 'node/node'
        dependencies = Path(opened['playwright']) / 'node_modules'
        env = {'PATH': '/usr/bin:/bin', 'NODE_PATH': str(dependencies)}
        subprocess.run([node, '--check', host], check=True, env=env)
        subprocess.run([node, '-e', 'require("playwright-core").chromium || process.exit(1)'],
                       cwd=directory, check=True, env=env)
        return opened

    cache = root / 'cache'
    assert digest(old) != digest(new)
    for label, host in [('baseline', old), ('host_upgrade', new)]:
        transfers = []
        with serve(feed, transfers) as origin:
            assert launch_cache(cache, host, origin) == cold['paths']
        assert not transfers
        report[label] = {'host_sha256': digest(host), 'transfers': transfers}
    # The loopback server no longer exists.
    assert launch_cache(cache, new, origin) == cold['paths']
    report['offline'] = 'opened'

    # Never tamper with the in-use cache. Import verified Node + Playwright from
    # the old staged runtime without importing its old Chromium or Host script.
    with tempfile.TemporaryDirectory(dir=root) as workspace:
        scratch = Path(workspace)
        for part in ['node', 'playwright']:
            dest = scratch / pins[part]['sha256']
            for member in pins[part]['files']:
                (dest / member).parent.mkdir(exist_ok=True, parents=True)
                shutil.copy2(runtime / member, dest / member)
            assert inventory(dest) == pins[part]['files']
        transfers = []
        with serve(feed, transfers) as origin:
            migrated = launch_cache(scratch, new, origin)
        assert transfers == [[pins['cef']['sha256'], pins['cef']['bytes']]]
        report['migration'] = transfers
        victim = Path(migrated['playwright']) / 'package.json'
        expected = digest(victim)
        # Change a byte without altering size. Rehashing should detect it.
        with victim.open('r+b') as f:
            f.write(b'!')
        assert digest(victim) != expected
        transfers = []
        with serve(feed, transfers) as origin:
            assert launch_cache(scratch, new, origin) == migrated
        assert digest(victim) == expected
        assert transfers == [[pins['playwright']['sha256'], pins['playwright']['bytes']]]
        report['repair'] = transfers

        # Corrupt a same-size archive and verify the bad download is never activated.
        with tempfile.TemporaryDirectory(dir=root) as invalid:
            bad_feed = Path(invalid)
            archive = pins['playwright']['sha256'] + '.zip'
            shutil.copyfile(feed / archive, bad_feed / archive)
            with (bad_feed / archive).open('r+b') as f:
                f.write(b'!')
            victim.unlink()
            transfers = []
            with serve(bad_feed, transfers) as origin:
                try:
                    resolve(scratch, pins, origin)
                except ValueError as error:
                    assert str(error) == 'Hash mismatch'
                else:
                    raise AssertionError('Invalid payload accepted')
            assert not victim.exists()
            assert transfers == report['repair']
            report['damaged_response'] = 'rejected'
    for path in (paths['cef'] / 'Frameworks').iterdir():
        subprocess.run(['codesign', '--verify', '--strict', '--deep', path], check=True)
    report['ad_hoc_signature_verification'] = 'ok'
    report['components'] = {part: {k: p[k] for k in ('bytes', 'unpacked')} for part, p in pins.items()}
    print(json.dumps(report, indent=2))
    (root / 'replay.json').write_text(json.dumps(report, indent=2))


if __name__ == '__main__':
    replay(*map(Path, sys.argv[1:]))
