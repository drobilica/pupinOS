"""Inspect locked inputs as data before Cargo can compile them."""
from datetime import datetime, timedelta, timezone
from functools import cache
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib
import urllib.request

PROJECTS = ('firstboot', 'megalinkd', 'pupin-system')
REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index'
SDK = 'https://github.com/drobilica/pupin-sdk'
SDK_SOURCE = re.compile(r'git\+' + re.escape(SDK) + r'\?tag=(v\d+\.\d+\.\d+)#([0-9a-f]{40})')
BASELINE = 'b30808cc569f2dfb39d1df29b131b7fb00675663'
CRYPTO = set("""
aead argon2 base16ct base64ct blake2 blake3 block-buffer chacha20 chacha20poly1305
cipher cmov const-oid constant_time_eq crypto-bigint crypto-common ctutils
curve25519-dalek curve25519-dalek-derive der digest ecdsa elliptic-curve ff
fiat-crypto getrandom group hkdf hmac hybrid-array inout opaque-ke p256
password-hash pkcs8 poly1305 primefield primeorder rand rand_chacha rand_core
ring sec1 serdect sha2 signature snow spki subtle universal-hash untrusted voprf
wnaf zeroize zeroize_derive
""".split())


def read(*args):
    return subprocess.check_output(args, text=True, timeout=180)


def github(path):
    return json.loads(read('gh', 'api', 'repos/' + path))


def old_enough(date, days):
    return datetime.fromisoformat(date) + timedelta(days=days) <= datetime.now(timezone.utc)


@cache
def versions(name):
    if not re.fullmatch(r'[a-zA-Z0-9_-]+', name):
        raise ValueError('invalid crate name')
    request = urllib.request.Request(f'https://crates.io/api/v1/crates/{name}/versions',
                                     headers={'User-Agent': 'pupinOS (github.com/drobilica/pupinOS)'})
    time.sleep(1)
    with urllib.request.urlopen(request, timeout=30) as response:
        return {v['num']: v for v in json.load(response)['versions']}


def locked(text):
    return tomllib.loads(text)['package']


def identity(p):
    return p['name'], p['version'], p.get('source'), p.get('checksum')


def build_code(metadata):
    packages = metadata['packages']
    def targets(kind):
        return {p['id'] for p in packages for t in p['targets'] if kind in t['kind']}

    graph = {node['id']: node['deps'] for node in metadata['resolve']['nodes']}
    pending = list(targets('proc-macro'))
    for deps in graph.values():
        pending.extend(dep['pkg'] for dep in deps
                       if any(k['kind'] == 'build' for k in dep['dep_kinds']))
    compiled = set()
    while pending:
        package = pending.pop()
        if package not in compiled:
            compiled.add(package)
            pending.extend(dep['pkg'] for dep in graph[package]
                           if any(k['kind'] != 'dev' for k in dep['dep_kinds']))
    special = compiled | targets('custom-build')
    return {(p['name'], p['version']) for p in packages if p['id'] in special}


def approved(p, approvals):
    return any(all(item[key] == p[key] for key in ('name', 'version', 'checksum'))
               and re.fullmatch(r'(RUSTSEC-\d{4}-\d+|GHSA-[\w-]+|CVE-\d{4}-\d+)', item['advisory'])
               and datetime.now(timezone.utc) < item['expires'] for item in approvals)


def inspect_crate(p, previous, special, approvals=()):
    name, version, _, checksum = identity(p)
    releases = versions(name)
    release = releases[version]
    if release['yanked'] or not checksum or release['checksum'] != checksum:
        raise ValueError(f'{name} {version} yanked or checksum mismatch')
    publisher = (release['published_by'] or {}).get('id')
    publishers = {(releases[v]['published_by'] or {}).get('id') for v in previous}
    days = 30 if name in CRYPTO else 7
    reasons = []
    if not previous:
        reasons.append('new crate')
    elif not publisher or publishers != {publisher}:
        reasons.append('publisher changed or unknown')
    if special and name not in {'serde', 'serde_core', 'serde_derive', 'memchr'}:
        reasons.append('review build-time code')
    if name in CRYPTO:
        reasons.append('cryptography or authentication')
    print(name, version, release['created_at'], f'{days} days', 'publisher', publisher,
          'build-time code' if special else '', ', '.join(reasons))
    if not old_enough(release['created_at'], days):
        if approved(p, approvals):
            print('Explicit critical fix exception. Manual merge only.')
            return 'review'
        return 'wait'
    return 'review' if reasons else 'pass'


@cache
def check_tag(repo, tag, sha):
    ref = github(f'{repo}/git/ref/tags/{tag}')['object']
    if ref['type'] == 'tag':
        ref = github(f"{repo}/git/tags/{ref['sha']}")['object']
    if ref['type'] != 'commit' or ref['sha'] != sha:
        raise ValueError(f'unexpected tag target {repo} {tag}')


@cache
def sdk_ci(tag, sha):
    repo = 'drobilica/pupin-sdk'
    check_tag(repo, tag, sha)
    runs = github(f'{repo}/actions/workflows/ci.yml/runs?event=push&head_sha={sha}')
    for run in runs['workflow_runs']:
        if run['head_branch'] == tag and run['head_sha'] == sha and run['conclusion'] == 'success':
            jobs = github(f"{repo}/actions/runs/{run['id']}/jobs")
            return any(job['name'] == 'test' and job['conclusion'] == 'success' and
                       any(re.fullmatch(r'ubuntu-(?:latest|[0-9]+\.[0-9]+)-arm', label)
                           for label in job['labels']) and
                       any(step['name'] == 'Run cargo test --workspace --locked' and
                           step['conclusion'] == 'success' for step in job['steps'])
                       for job in jobs['jobs'])
    return False


def action_pins(text):
    pins = set()
    for line in text.splitlines():
        if line.strip() in ('uses: ./.github/workflows/packages.yml', 'uses: ./.github/workflows/advisories.yml'):
            continue
        if re.match(r'^\s*(-\s*)?uses:', line):
            pin = re.fullmatch(r'\s*(?:-\s*)?uses: ([\w.-]+/[\w.-]+)(?:/[\w./-]+)?@'
                               r'([a-f0-9]{40}) # (v\d+\.\d+\.\d+)', line)
            if not pin:
                raise ValueError(f'expected pinned workflow action with release tag: {line}')
            pins.add(pin.groups())
    return pins


def verify_action(repo, sha, tag):
    check_tag(repo, tag, sha)
    release = github(f'{repo}/releases/tags/{tag}')
    if release['prerelease'] or not old_enough(release['published_at'], 7):
        raise ValueError(f'{repo} {tag} requires a stable release at least 7 days old')


def check_actions():
    pins = set()
    for path in Path('.github/workflows').glob('*.y*ml'):
        pins.update(action_pins(path.read_text()))
    for repo, sha, tag in sorted(pins):
        verify_action(repo, sha, tag)


def candidates(current, before, baseline):
    return [p for p in current if 'source' in p and
            (identity(p) not in before or (p['source'] == REGISTRY and identity(p) not in baseline))]


def inspect_project(project, base):
    path = f'{project}/Cargo.lock'
    old = locked(read('git', 'show', f'{base}:{path}'))
    before = {identity(p) for p in old}
    current = locked(Path(path).read_text())
    baseline = {identity(p) for p in locked(read('git', 'show', f'{BASELINE}:{path}'))}
    changes = candidates(current, before, baseline)
    removed = before - {identity(p) for p in current}
    approvals = ()
    if changes and read('git', 'ls-tree', base, '--', '.github/dependency-exceptions.toml'):
        approvals = tomllib.loads(read('git', 'show', f'{base}:.github/dependency-exceptions.toml')).get('approval', [])
    statuses = set()
    for p in changes:
        if p['source'] == REGISTRY:
            continue
        match = SDK_SOURCE.fullmatch(p['source'])
        if not match or not sdk_ci(*match.groups()):
            raise ValueError(f"unverified SDK or unapproved source {p['source']}")
    manifest = f'{project}/Cargo.toml'
    metadata = json.loads(read('cargo', 'metadata', '--format-version', '1', '--locked',
                               '--manifest-path', manifest))
    special = build_code(metadata)
    reviewed = {'serde': 'custom-build', 'serde_core': 'custom-build', 'serde_derive': 'proc-macro'}
    changed = {(p['name'], p['version']) for p in changes if identity(p) not in before}
    for package in metadata['packages']:
        if (package['name'], package['version']) not in changed:
            continue
        for target in package['targets']:
            for kind in {'custom-build', 'proc-macro'} & set(target['kind']):
                if reviewed.get(package['name']) != kind:
                    print('Review executable build target', package['name'], kind)
                    statuses.add('review')
    for p in changes:
        if p['source'] == REGISTRY:
            previous = [v for name, v, source, _ in removed
                        if name == p['name'] and source == REGISTRY]
            status = inspect_crate(p, previous, (p['name'], p['version']) in special, approvals)
            if status == 'wait' or identity(p) not in before:
                statuses.add(status)
    subprocess.run(['cargo-deny', '--config', 'deny.toml', '--manifest-path', manifest,
                    '--locked', '--offline', 'check', 'sources'], check=True, timeout=120)
    return statuses


def sdk_alignment(root=Path('.')):
    pins = set()
    for project in ('megalinkd', 'pupin-system'):
        folder = root / project
        deps = tomllib.loads((folder / 'Cargo.toml').read_text())['dependencies']
        names = {'pupin-gfx', 'pupin-engine'}
        if project == 'megalinkd':
            names.add('megalink-server')
        packages = tomllib.loads((folder / 'Cargo.lock').read_text())['package']
        locked = {}
        for package in packages:
            source = package.get('source', '')
            if source.startswith('git+' + SDK):
                match = SDK_SOURCE.fullmatch(source)
                if not match or package['version'] != match[1][1:]:
                    raise ValueError('invalid SDK lock in ' + project)
                pins.add(match.groups())
                locked[package['name']] = match[1]
        for name in names:
            spec = deps.get(name, {})
            if (not isinstance(spec, dict) or spec.get('git') != SDK
                    or name not in locked or spec.get('tag') != locked[name]):
                raise ValueError(f'{project} SDK mismatch for {name}')
    if len(pins) != 1:
        raise ValueError('megalinkd and pupin-system must use the same SDK tag and commit')


def main():
    base = sys.argv[1] or 'HEAD'
    if not re.fullmatch('[a-f0-9]{40}|HEAD', base):
        raise ValueError('missing trusted Git baseline')
    if not sys.argv[2:]:
        sdk_alignment()
        check_actions()
    statuses = set()
    for project in sys.argv[2:] or PROJECTS:
        statuses.update(inspect_project(project, base))
    if 'wait' in statuses:
        print('Dependency cooldown active. Rebuild after the release ages.', file=sys.stderr)
        return 2
    if 'GITHUB_OUTPUT' in os.environ:
        with open(os.environ['GITHUB_OUTPUT'], 'a') as out:
            print('automatic=' + ('false' if 'review' in statuses else 'true'), file=out)
    return 0


if __name__ == '__main__':
    sys.exit(main())
