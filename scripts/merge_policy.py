"""Check a Dependabot diff as data. Never check out or execute the PR here."""
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

LOCKS = {f'{name}/Cargo.lock' for name in ('firstboot', 'megalinkd', 'pupin-system')}
UTILITIES = {'adler2', 'arrayvec', 'autocfg', 'bitflags', 'cfg-if', 'equivalent',
             'memchr', 'once_cell', 'pin-project-lite', 'simd-adler32', 'slab', 'serde', 'serde_core', 'serde_derive', 'zlib-rs'}
REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index'
BOT = 'dependabot[bot]'


class Hold(Exception):
    pass


def require(condition, message):
    if not condition:
        raise Hold(message)


def patch_changes(old, new):
    before, after = tomllib.loads(old), tomllib.loads(new)
    a, b = before.pop('package'), after.pop('package')
    require(before == after and len(a) == len(b), 'lock format or package count changed')
    changes = []
    for left, right in zip(a, b):
        if left == right:
            continue
        name = left['name']
        require(name in UTILITIES and left.get('source') == REGISTRY,
                f'{name} needs review')
        previous, current = left.pop('version'), right.pop('version')
        old_hash, new_hash = left.pop('checksum'), right.pop('checksum')
        require(left == right, 'package identity or dependency graph changed')
        require(old_hash != new_hash and re.fullmatch('[0-9a-f]{64}', new_hash),
                'unexpected checksum')
        pattern = r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)'
        x, y = re.fullmatch(pattern, previous), re.fullmatch(pattern, current)
        require(x and y and x.groups()[:2] == y.groups()[:2] and int(x[3]) < int(y[3])
                and x.groups()[:2] != ('0', '0'), 'not a forward patch')
        changes.append(f'{name} {previous} -> {current}')
    require(changes, 'no eligible patches')
    return changes


SDK_URL = 'https://github.com/drobilica/pupin-sdk'
SDK_PROJECTS = {'megalinkd', 'pupin-system'}


def sdk_changes(files):
    projects = {path.split('/')[0] for path in files}
    require(projects <= SDK_PROJECTS and
            set(files) == {f'{p}/Cargo.{ext}' for p in projects for ext in ('toml', 'lock')},
            'expected SDK manifest and matching lockfile only')
    revisions = set()
    for project in projects:
        left, right = [tomllib.loads(t) for t in files[project + '/Cargo.toml']]
        tags = set()
        for name, dep in left['dependencies'].items():
            if not isinstance(dep, dict) or dep.get('git') != SDK_URL:
                continue
            new = right['dependencies'].get(name)
            require(isinstance(new, dict) and 'tag' in new and 'tag' in dep, 'missing SDK tag')
            tags.add((dep['tag'], new['tag']))
            dep['tag'] = new['tag']
        require(left == right and len(tags) == 1, 'mixed SDK or manifest changes')
        old, new = tags.pop()
        pattern = r'v([1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)'
        a, b = re.fullmatch(pattern, old), re.fullmatch(pattern, new)
        require(a and b and a.groups()[:2] == b.groups()[:2] and int(a[3]) < int(b[3]),
                'SDK migration requires review')
        before, after = [tomllib.loads(t) for t in files[project + '/Cargo.lock']]
        count = 0
        for previous, candidate in zip(before['package'], after['package']):
            source = previous.get('source', '')
            if not source.startswith('git+' + SDK_URL + '?tag='):
                continue
            target = candidate.get('source', '')
            require(re.fullmatch(re.escape(f'git+{SDK_URL}?tag={old}#') + '[a-f0-9]{40}', source)
                    and re.fullmatch(re.escape(f'git+{SDK_URL}?tag={new}#') + '[a-f0-9]{40}', target)
                    and previous['version'] == old[1:] and candidate['version'] == new[1:],
                    'unexpected SDK lock revision')
            revisions.add(target)
            previous.update(version=new[1:], source=target)
            count += 1
        require(count and before == after, 'SDK graph changed')
    require(len(revisions) == 1, 'inconsistent SDK revisions')
    return revisions.pop()


def git(*args):
    return subprocess.check_output(['git', *args], timeout=60, text=True).rstrip('\n')


def api(path):
    return json.loads(subprocess.check_output(
        ['gh', 'api', f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"], timeout=30))


def eligible(pr, run, repo):
    require(pr['state'] == 'open' and not pr['draft'] and pr['base']['ref'] == 'main',
            'not an open main PR')
    require(pr['user']['login'] == BOT and pr['head']['repo']['full_name'] == repo
            and pr['head']['ref'].startswith('dependabot/cargo/'), 'unexpected PR origin')
    require(pr['head']['sha'] == run['head_sha'] and pr['head']['ref'] == run['head_branch'],
            'PR changed since CI')
    require(pr['mergeable_state'] == 'clean' and not pr['requested_reviewers']
            and not pr['requested_teams'], 'merge blocked or review requested')
    require(not any(label['name'].lower() in ('hold', 'do-not-merge') for label in pr['labels']),
            'maintainer hold')


def verify():
    run = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())['workflow_run']
    repo = os.environ['GITHUB_REPOSITORY']
    require(run['path'] == '.github/workflows/build.yml' and run['event'] == 'pull_request'
            and run['head_repository']['full_name'] == repo and run['conclusion'] == 'success'
            and run['actor']['login'] == BOT, 'not a successful Dependabot PR build')
    prs = api(f"commits/{run['head_sha']}/pulls")
    require(len(prs) == 1, 'ambiguous PR')
    number = prs[0]['number']
    pr = api(f'pulls/{number}')
    eligible(pr, run, repo)
    base, head = pr['base']['sha'], pr['head']['sha']
    require(base == git('rev-parse', 'HEAD'), 'main changed')
    require(not api(f'pulls/{number}/reviews'), 'existing human or bot review')
    git('fetch', '--no-tags', 'origin', f'refs/pull/{number}/merge')
    merge = git('rev-parse', 'FETCH_HEAD')
    require(git('show', '-s', '--format=%P', merge) == f'{base} {head}', 'stale merge')
    require(git('rev-list', '--count', f'{base}..{head}') == '1',
            'multiple commits require review')
    jobs = api(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")
    successful = {job['name'] for job in jobs['jobs'] if job['conclusion'] == 'success'}
    require({'test', 'image', f'patch audit {merge}'} <= successful, 'missing exact build checks')
    require(any(job['name'] == 'changes' and job['conclusion'] == 'success' and
                any(step['name'] == f'Eligible for automatic merge {merge}' and step['conclusion'] == 'success'
                    for step in job['steps']) for job in jobs['jobs']), 'missing automatic eligibility')
    paths = git('diff', '--no-renames', '--name-only', '-z', base, merge).rstrip('\0').split('\0')
    manifests = {f'{p}/Cargo.toml' for p in SDK_PROJECTS}
    require(set(paths) <= LOCKS | manifests, 'unexpected files')
    files = {}
    for path in paths:
        for sha in (base, merge):
            require(git('ls-tree', sha, '--', path).startswith('100644 blob '), 'file mode changed')
        files[path] = git('show', f'{base}:{path}'), git('show', f'{merge}:{path}')
    if set(paths) & manifests:
        print(sdk_changes(files))
    else:
        for path, contents in files.items():
            print(path, *patch_changes(*contents))
    latest = api(f'pulls/{number}')
    eligible(latest, run, repo)
    require(latest['base']['sha'] == base and latest['merge_commit_sha'] == merge,
            'merge changed during checks')
    with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
        print(f'number={number}\nhead={head}\nbase={base}\nmerge={merge}', file=output)


if __name__ == '__main__':
    try:
        verify()
    except Hold as reason:
        print(f'Left for review: {reason}')
