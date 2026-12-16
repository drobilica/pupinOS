"""Inspect the actual image and bind its package list to the CI artifacts."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import sys

from upstream import records, require, run


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def installed(image):
    with tempfile.TemporaryDirectory() as tmp:
        disk = Path(tmp) / 'disk'
        root = Path(tmp) / 'root'
        subprocess.run(['zstd', '-dq', image, '-o', disk], check=True)
        table = json.loads(run('sfdisk', '--json', disk))['partitiontable']
        part, = [p for p in table['partitions'] if p['type'] == '83']
        with disk.open('rb') as source, root.open('wb') as target:
            source.seek(part['start'] * table['sectorsize'])
            remaining = part['size'] * table['sectorsize']
            while remaining:
                data = source.read(min(remaining, 1024 * 1024))
                require(data, 'truncated root partition')
                target.write(data)
                remaining -= len(data)
        status = run('debugfs', '-R', 'cat /var/lib/dpkg/status', root).decode()
        return {p['Package']: p['Version'] for p in records(status)
                if p.get('Status', '').endswith(' ok installed')}


def main(out):
    image, = out.glob('*.img.zst')
    packages = installed(image)
    for package in ('pupinui', 'pupinos-megalink', 'pupinos-firstboot', 'pupinos-system',
                    'pupinos-kernel-zero', 'raspi-firmware', 'pupinos-updater', 'pupinos-release'):
        require(package in packages, f'missing {package}')
    files = [image, Path(str(image) + '.sha256'), out / 'imager.json']
    expected = {p for p in packages if p.startswith('pupinos-')}
    for deb in sorted((out / 'debs').glob('*.deb')):
        name = run('dpkg-deb', '-f', deb, 'Package').decode().strip()
        version = run('dpkg-deb', '-f', deb, 'Version').decode().strip()
        require(packages.get(name) == version, f'unexpected installed version of {name}')
        expected.remove(name)
        files.append(deb)
    require(not expected, f'missing package artifacts {expected}')
    manifest = dict(release=json.loads(Path('release.json').read_text()),
                    source=run('git', 'rev-parse', 'HEAD').decode().strip(),
                    builder=Path('rpi-image-gen.ref').read_text().strip(),
                    m5=Path('packages/hw-zero/m5.ref').read_text().strip(),
                    rust=run('rustc', '--version').decode().strip(),
                    locks={str(p): sha(p) for p in Path('.').glob('*/Cargo.lock')},
                    headers=sys.argv[2], packages=packages,
                    files={str(p.relative_to(out)): sha(p) for p in files})
    require(manifest['files'][image.name] == files[1].read_text().split()[0], 'image mismatch')
    data = out / 'candidate.json'
    data.write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    print(f'Candidate {sha(data)} with {len(packages)} packages')


if __name__ == '__main__':
    main(Path(sys.argv[1]))
