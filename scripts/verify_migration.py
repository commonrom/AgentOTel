"""Rehearse a host + SDK upgrade, split dependency rejection and offline rollback."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from check_pin import URL, check_pin

ROOT = Path(__file__).resolve().parents[1]
# Last pre-0.4 public test baseline, not a substitute for a host's own rollback build.
BASE = 'cd022ed19c7d8064151b5b8e7a7238522d54fb04'


def manifest(path, name, revision, feature, extra=''):
    path.write_text(f'''[package]
name = "{name}"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
agent-otel = {{ git = "{URL}", rev = "{revision}", default-features = false, features = ["{feature}"] }}
{extra}
''')


def rehearse(work: Path, target: str):
    env = dict(os.environ, GIT_TERMINAL_PROMPT='0', CARGO_NET_GIT_FETCH_WITH_CLI='true')
    env.setdefault('CARGO_TARGET_DIR', str(work / 'build'))
    lock = work / 'Cargo.lock'
    host = work / 'Cargo.toml'
    sdk = work / 'sdk/Cargo.toml'
    output = work / 'events.jsonl'
    for source, dest in [('host', 'src/main.rs'), ('sdk', 'sdk/src/lib.rs')]:
        (work / dest).parent.mkdir(parents=True)
        (work / dest).write_bytes((ROOT / f'scripts/consumers/{source}.rs').read_bytes())

    def cargo(*args):
        subprocess.run(['cargo', *args], cwd=work, env=env, check=True, timeout=300)

    def configure(host_rev, sdk_rev, extra=''):
        manifest(host, 'example-host', host_rev, 'local',
                 'example-sdk = { path = "sdk" }\n' + extra + '\n[workspace]')
        manifest(sdk, 'example-sdk', sdk_rev, 'runtime')

    def run(revision, stage):
        check_pin(lock, revision)
        output.unlink(missing_ok=True)
        cargo('run', '--offline', '--locked', '--quiet')
        event, = map(json.loads, output.read_text().splitlines())
        if ((work / 'duplicate.jsonl').exists() or event['message'] != 'from-sdk'
                or event['service'] != 'migration-host' or not event['trace_id']
                or not event['span_id'] or event['attributes']['session_id'] != 'fixture'
                or not event['attributes']['journey_id']):
            raise RuntimeError('unexpected file output or missing context')
        print(f'PASS {stage} {revision}: one runtime, one correlated JSONL record', flush=True)

    def reject(expected):
        cargo('generate-lockfile', '--offline')
        try:
            check_pin(lock, target)
        except ValueError as exc:
            if expected not in str(exc):
                raise
            print(f'PASS rejected: {exc}', flush=True)
        else:
            raise RuntimeError('unsafe dependency graph accepted')

    configure(BASE, BASE)
    cargo('fetch')
    run(BASE, 'baseline')
    previous = {path: path.read_bytes() for path in (host, sdk, lock)}
    configure(target, target)
    cargo('fetch')
    run(target, 'candidate')
    configure(target, BASE)
    reject('exactly one')
    configure(target, target, 'local-log = { path = "legacy" }')
    (work / 'legacy/src').mkdir(parents=True)
    (work / 'legacy/src/lib.rs').touch()
    (work / 'legacy/Cargo.toml').write_text('[package]\nname="local-log"\nversion="0.0.0"\nedition="2024"\n')
    reject('legacy local-log')
    for path, data in previous.items():
        path.write_bytes(data)
    run(BASE, 'rollback')
    if any(path.read_bytes() != data for path, data in previous.items()):
        raise RuntimeError('rollback modified the restored manifest or lock')


if __name__ == '__main__':
    revision = sys.argv[1] if len(sys.argv) > 1 else subprocess.check_output(
        ['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    if not re.fullmatch('[a-f0-9]{40}', revision) or revision == BASE:
        raise SystemExit('Pass a full candidate SHA distinct from the test baseline')
    with tempfile.TemporaryDirectory(prefix='agent-otel-migration-') as tmp:
        rehearse(Path(tmp), revision)
