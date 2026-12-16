"""Check a Dependabot diff as data. Never check out or execute the PR here."""
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

LOCKS = {f'{name}/Cargo.lock' for name in ('firstboot', 'megalinkd', 'pupin-system')}
UTILITIES = {'autocfg', 'memchr', 'serde', 'serde_core', 'serde_derive', 'zlib-rs'}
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
    paths = git('diff', '--no-renames', '--name-only', '-z', base, merge).rstrip('\0').split('\0')
    require(set(paths) <= LOCKS, 'files outside the three lockfiles')
    for path in paths:
        for sha in (base, merge):
            require(git('ls-tree', sha, '--', path).startswith('100644 blob '), 'file mode changed')
        print(path, *patch_changes(git('show', f'{base}:{path}'), git('show', f'{merge}:{path}')))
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
