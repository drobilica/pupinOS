"""Check a dependency diff as data. Never check out or execute the PR here."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dependencies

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


def version(tag):
    require(re.fullmatch(r'v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)', tag),
            'expected a stable SDK version')
    return tuple(map(int, tag[1:].split('.')))


def sdk_changes(files):
    require(set(files) == {f'{p}/Cargo.{ext}' for p in SDK_PROJECTS for ext in ('toml', 'lock')},
            'need both SDK manifests and lockfiles')
    revisions = set()
    for project in SDK_PROJECTS:
        left, right = [tomllib.loads(t) for t in files[project + '/Cargo.toml']]
        tags = set()
        for name, dep in left['dependencies'].items():
            if not isinstance(dep, dict) or dep.get('git') != SDK_URL:
                continue
            new = right['dependencies'].get(name)
            require(isinstance(new, dict) and 'tag' in new and 'tag' in dep, 'missing SDK tag')
            require(version(new['tag']) > version(dep['tag']), 'all SDK tags must move forward')
            tags.add(new['tag'])
            dep['tag'] = new['tag']
        require(left == right and len(tags) == 1, 'mixed SDK or manifest changes')
        tag = tags.pop()
        before, after = [tomllib.loads(t) for t in files[project + '/Cargo.lock']]
        count = 0
        for previous, candidate in zip(before['package'], after['package']):
            if not previous.get('source', '').startswith('git+' + SDK_URL + '?tag='):
                continue
            target = candidate.get('source', '')
            require(re.fullmatch(re.escape(f'git+{SDK_URL}?tag={tag}#') + '[a-f0-9]{40}', target)
                    and candidate['version'] == tag[1:], 'unexpected SDK lock revision')
            revisions.add(target)
            previous.update(version=tag[1:], source=target)
            count += 1
        require(count and before == after, 'SDK graph or third-party lock changed')
    require(len(revisions) == 1, 'inconsistent SDK revisions')
    return tag


WORKFLOWS = {f'.github/workflows/{name}.yml' for name in ('advisories', 'build', 'packages')}
ACTIONS = {'actions/cache/restore', 'actions/cache/save', 'actions/checkout',
           'actions/upload-artifact', 'Swatinem/rust-cache'}
PROBES = {'maintenance / inventory', 'maintenance / hardware', 'reports / rust',
          'reports / debian', 'cache-probe'} | {
    f'maintenance / rust ({name})' for name in ('firstboot', 'megalinkd', 'pupin-system')}
PIN = re.compile(r'^( +(?:- )?uses: )([\w./-]+)@([0-9a-f]{40}) # (v[0-9]+\.[0-9]+\.[0-9]+)$')


def action_changes(files):
    require(set(files) == WORKFLOWS, 'need all workflow snapshots')
    updates, pins = set(), {}
    for before, after in files.values():
        left, right = before.split('\n'), after.split('\n')
        require(len(left) == len(right), 'workflow line count changed')
        for old, new in zip(left, right):
            a, b = PIN.fullmatch(old), PIN.fullmatch(new)
            if old != new:
                require(a and b and a.groups()[:2] == b.groups()[:2] and a[2] in ACTIONS,
                        'only approved action pins may change')
                require(a[3] != b[3] and version(b[4]) > version(a[4]), 'expected forward release')
                updates.add(b[2])
            if b and b[2] in ACTIONS:
                repo = '/'.join(b[2].split('/')[:2])
                require(pins.setdefault(repo, (b[3], b[4])) == (b[3], b[4]), 'mixed action pins')
    require(updates, 'no action upgrades')
    for repo, (sha, tag) in pins.items():
        if any(name == repo or name.startswith(repo + '/') for name in updates):
            dependencies.verify_action(repo, sha, tag)
            print('Verified', repo, tag, sha)


def action_checks(run, successful):
    require(PROBES <= successful, f'missing workflow checks: {sorted(PROBES - successful)}')
    artifacts = api(f"actions/runs/{run['id']}/artifacts?per_page=100")['artifacts']
    present = {a['name'] for a in artifacts if not a['expired'] and a['size_in_bytes'] > 0
               and a['created_at'] >= run['run_started_at']}
    require({'pupinOS-zero', 'upstream-report', 'hardware-review', 'rustsec'} <= present,
            'missing workflow artifacts')


def origin_allowed(login, branch, repo):
    return ((login == BOT and branch.startswith(('dependabot/cargo/', 'dependabot/github_actions/'))) or
            (login == repo.split('/')[0] and branch.startswith('sdk-sync/v')))


def git(*args):
    output = subprocess.check_output(['git', *args], timeout=60).decode()
    return output if args[0] == 'show' and ':' in args[-1] else output.rstrip('\n')


def api(path):
    return json.loads(subprocess.check_output(
        ['gh', 'api', f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"], timeout=30))


def eligible(pr, run, repo):
    require(pr['state'] == 'open' and not pr['draft'] and pr['base']['ref'] == 'main',
            'not an open main PR')
    require(pr['user']['login'] == run['actor']['login'] and pr['head']['repo']['full_name'] == repo
            and origin_allowed(pr['user']['login'], pr['head']['ref'], repo), 'unexpected PR origin')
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
            and origin_allowed(run['actor']['login'], run['head_branch'], repo), 'unexpected PR build')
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
    actions = run['head_branch'].startswith('dependabot/github_actions/')
    require(set(paths) <= (WORKFLOWS if actions else LOCKS | manifests), 'unexpected files')
    if actions:
        paths = sorted(WORKFLOWS)
    files = {}
    for path in paths:
        for sha in (base, merge):
            require(git('ls-tree', sha, '--', path).startswith('100644 blob '), 'file mode changed')
        files[path] = git('show', f'{base}:{path}'), git('show', f'{merge}:{path}')
    if actions:
        action_changes(files)
        action_checks(run, successful)
    elif set(paths) & manifests:
        tag = sdk_changes(files)
        require(run['actor']['login'] == BOT or run['head_branch'] == 'sdk-sync/' + tag,
                'SDK branch and release differ')
        require(any(job['name'] == 'test' and job['conclusion'] == 'success' and
                    any(step['name'] == 'SDK integration' and step['conclusion'] == 'success'
                        for step in job['steps']) for job in jobs['jobs']), 'missing SDK integration')
        print('Aligned SDK', tag)
    else:
        require(run['actor']['login'] == BOT, 'owner sync branches are SDK-only')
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
