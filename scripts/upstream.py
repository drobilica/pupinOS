"""Resolve the signed trixie ARM64 indexes used for CI and maintenance."""
from datetime import datetime, timezone, timedelta
from email.utils import parsedate_to_datetime
import gzip
import hashlib
import lzma
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PI = 'https://archive.raspberrypi.com/debian'
PUPIN = 'https://drobilica.com/apt'


def run(*args):
    return subprocess.check_output(args, timeout=65)


def fetch(url):
    return run('curl', '--max-time', '55', '--retry', '1', '-fsSL', url)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def records(data):
    for paragraph in data.strip().split('\n\n'):
        if paragraph:
            yield dict(line.split(': ', 1) for line in paragraph.splitlines()
                       if not line.startswith((' ', '\t')) and ': ' in line)


def decode(release, index, now, suite='trixie', path='main/binary-arm64/Packages.gz'):
    fields = next(records(release))
    require(fields.get('Codename') == suite and 'arm64' in fields.get('Architectures', '').split(),
            'unexpected distribution or architecture')
    age = now - parsedate_to_datetime(fields['Date'])
    require(-timedelta(hours=1) <= age <= timedelta(days=30), 'stale or future index')
    if 'Valid-Until' in fields:
        require(now < parsedate_to_datetime(fields['Valid-Until']), 'expired index')
    expected = [hashlib.sha256(index).hexdigest(), str(len(index)), path]
    require(expected in [line.split() for line in release.splitlines()], 'index checksum mismatch')
    decompress = gzip.decompress if path.endswith('.gz') else lzma.decompress
    packages = list(records(decompress(index).decode()))
    require(packages and all('Package' in p and 'Version' in p for p in packages),
            'empty or incomplete package index')
    return packages


def archive(base, key, suite='trixie', path='main/binary-arm64/Packages.gz'):
    url = f'{base}/dists/{suite}/'
    with tempfile.TemporaryDirectory() as tmp:
        signed = Path(tmp) / 'InRelease'
        signed.write_bytes(fetch(url + 'InRelease'))
        release = run('gpgv', '--keyring', ROOT / 'keys' / key, '--output', '-', signed)
    return decode(release.decode(), fetch(url + path), datetime.now(timezone.utc), suite, path)


def compare_versions(a, op, b):
    result = subprocess.run(['dpkg', '--compare-versions', a, op, b], check=False)
    require(result.returncode in (0, 1), 'invalid Debian version')
    return result.returncode == 0


def newest(packages, name):
    best = None
    for pkg in packages:
        if pkg['Package'] != name:
            continue
        if best is None or compare_versions(pkg['Version'], 'gt', best['Version']):
            best = pkg
    require(best, f'missing {name}')
    return best


def kernel(pi):
    abis = [p['Package'][12:] for p in pi
            if re.fullmatch(r'linux-image-\d+(?:\.\d+)+\+rpt-rpi-v8', p['Package'])]
    abi = max(abis, key=lambda a: tuple(map(int, a.split('+')[0].split('.'))))
    image = newest(pi, 'linux-image-' + abi)['Version']
    headers = newest(pi, 'linux-headers-' + abi)['Version']
    require(image == headers, 'kernel and header revisions differ')
    return dict(kabi=abi, kver=image, hver=headers)


def compare(state, published, m5):
    require(re.fullmatch('[a-f0-9]{40}', m5), 'invalid M5 commit')
    meta = newest(published, 'pupinos-kernel-zero')
    match = re.fullmatch(
        r'linux-image-([0-9.]+\+rpt-rpi-v8) \(= ([^ )]+)\), '
        r'pupinos-hw-zero-\1 \((>=|=) ([^ )]+)\)', meta['Depends'])
    require(match, 'invalid kernel dependency')
    abi, version, op, minimum = match.groups()
    driver = newest(published, 'pupinos-hw-zero-' + abi)
    require(compare_versions(driver['Version'], 'ge' if op == '>=' else 'eq', minimum),
            'unsatisfied driver dependency')
    require(re.fullmatch('[a-f0-9]{40}', driver['X-M5-Commit']), 'invalid published M5')
    recipe = (ROOT / 'packages/hw-zero/inside.sh').read_text()
    revision = re.search(r'^rev=\$\{PUPINOS_HW_REV:-(\d+)\}$', recipe, re.M)
    require(revision, 'missing packaging revision')
    changed = (state['kabi'] != abi or state['kver'] != version or
               driver['X-M5-Commit'] != m5 or
               not driver['Version'].endswith('-' + revision.group(1)))
    return dict(**state, m5=m5, build=str(changed).lower())


def main():
    pi = archive(PI, 'raspberrypi-archive-keyring.pgp')
    state = kernel(pi)
    if '--kernel' not in sys.argv:
        published = archive(PUPIN, 'pupinos-archive-keyring.pgp')
        m5 = run('gh', 'api', 'repos/m5stack/m5stack-linux-dtoverlays/commits?path=modules&per_page=1',
                 '--jq', '.[0].sha').decode().strip()
        state = compare(state, published, m5)
        state['pinned_m5'] = (ROOT / 'packages/hw-zero/m5.ref').read_text().strip()
        state['ui'] = newest(published, 'pupinui')['Version']
        state['firmware'] = newest(pi, 'raspi-firmware')['Version']
    for key, value in state.items():
        require(re.fullmatch('[a-zA-Z0-9.+:~-]+', value), 'unexpected output')
        print(f'{key}={value}')


if __name__ == '__main__':
    main()
