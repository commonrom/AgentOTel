"""Build two independent Git consumers and verify real OTLP traffic on loopback."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
URL = 'https://github.com/commonrom/AgentOTel.git'
REV = sys.argv[1] if len(sys.argv)>1 else subprocess.check_output(
    ['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
if not re.fullmatch('[a-f0-9]{40}', REV):
    raise SystemExit('Pass the full 40-character commit SHA')


def build(directory, name):
    project = directory / name
    (project / 'src').mkdir(parents=True)
    (project / 'src/main.rs').write_bytes((ROOT / f'scripts/consumers/{name}.rs').read_bytes())
    (project / 'Cargo.toml').write_text(f'''[package]
name = "agent-otel-test-{name}"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
agent-otel = {{git = "{URL}", rev = "{REV}"}}
anyhow = "1"
'''+('''opentelemetry-proto = {version="0.31",default-features=false,features=["gen-tonic-messages","metrics","logs","trace"]}
prost = "0.14"
serde_json = "1"
tiny_http = "0.12"
''' if name == 'client' else ''))
    env = dict(os.environ, GIT_TERMINAL_PROMPT='0', CARGO_NET_GIT_FETCH_WITH_CLI='true')
    env.setdefault('CARGO_TARGET_DIR',str(directory / 'build'))
    result = subprocess.run(['cargo', 'build', '--message-format=json-render-diagnostics'],
                            cwd=project, check=True, stdout=subprocess.PIPE, text=True, env=env)
    packages = tomllib.loads((project / 'Cargo.lock').read_text())['package']
    sources = [p.get('source') for p in packages if p['name']=='agent-otel']
    if sources != [f'git+{URL}?rev={REV}#{REV}']:
        raise RuntimeError(f'{name} dependency mismatch')
    print(name, sources[0], flush=True)
    return next(msg['executable'] for msg in map(json.loads,result.stdout.splitlines())
                if msg.get('executable') and msg['target']['kind']==['bin'])


with tempfile.TemporaryDirectory(prefix='agent-otel-') as tmp:
    directory = Path(tmp)
    client = build(directory,'client')
    server = build(directory,'server')
    subprocess.run([client,server],cwd=directory,check=True,timeout=60,env={})
