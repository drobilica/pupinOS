"""Compare an image manifest with newer Debian security binaries."""
import json
from pathlib import Path
import sys

from upstream import archive, compare_versions, newest, require


def report(manifest, source, keyring):
    data = json.loads(manifest.read_text())
    require(data['source'] == source, 'wrong build inventory')
    installed = data['packages']
    require('dpkg' in installed and 'pupinos-system' in installed, 'incomplete inventory')
    print('Image source', source)
    security = archive('https://security.debian.org/debian-security', keyring.resolve(),
                       'trixie-security', 'main/binary-arm64/Packages.xz')
    changes = 0
    for name in sorted(installed.keys() & {p['Package'] for p in security}):
        fixed = newest(security, name)['Version']
        if compare_versions(fixed, 'gt', installed[name]):
            print(f'{name}: {installed[name]} -> {fixed}')
            changes += 1
    print(f'{changes} newer Debian security builds. Check vendor pins and backports before upgrading.')


if __name__ == '__main__':
    report(Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3]))
