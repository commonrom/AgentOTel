"""A release tag must identify the tested package, not just match the workflow glob."""
from pathlib import Path
import re
import sys
import tomllib

root = Path(__file__).resolve().parents[1]
package = tomllib.loads((root / 'Cargo.toml').read_text())['package']
lock = tomllib.loads((root / 'Cargo.lock').read_text())
versions = [p['version'] for p in lock['package'] if p['name'] == package['name']]
version = package['version']
if not re.fullmatch(r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}', version):
    raise SystemExit('Only stable numeric versions may be released')
if versions != [version] or package['publish'] is not False:
    raise SystemExit('Check package version, lockfile, and publish=false')
if len(sys.argv) > 1 and sys.argv[1] != 'v' + version:
    raise SystemExit('Tag does not match package version')
print(f'Validated {package["name"]} v{version}')
