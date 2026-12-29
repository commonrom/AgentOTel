"""Fail closed if a migrated consumer has more than one telemetry implementation."""
import argparse
from pathlib import Path
import re
import tomllib

URL = 'https://github.com/commonrom/AgentOTel.git'


def check_pin(lockfile: Path, rev: str) -> str:
    if not re.fullmatch('[a-f0-9]{40}', rev):
        raise ValueError('Pass a full 40-character commit SHA')
    packages = tomllib.loads(lockfile.read_text(encoding='utf-8'))['package']
    if any(p['name'] == 'local-log' for p in packages):
        raise ValueError('legacy local-log package still present')
    sources = [p.get('source') for p in packages if p['name'] == 'agent-otel']
    expected = f'git+{URL}?rev={rev}#{rev}'
    if sources != [expected]:
        raise ValueError('expected exactly one agent-otel from the pinned Git revision')
    return expected


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('revision')
    parser.add_argument('locks', type=Path, nargs='+')
    args = parser.parse_args()
    for path in args.locks:
        try:
            print(path, check_pin(path, args.revision))
        except (ValueError, KeyError, OSError) as exc:
            raise SystemExit(f'{path}: {exc}') from exc
