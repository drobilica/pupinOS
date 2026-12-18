"""Reuse a retained hardware review from a successful main maintenance run."""
import hashlib
import json
import os
from pathlib import Path
import subprocess


def artifact_name(state, recipe):
    inputs = [state[key] for key in ('kabi', 'kver', 'hver', 'm5')]
    digest = hashlib.sha256(json.dumps([recipe, inputs]).encode()).hexdigest()
    return 'hardware-review-' + digest


def retained(api, name):
    for item in api('actions/artifacts?name=' + name)['artifacts']:
        run = item.get('workflow_run') or {}
        if (item['name'] != name or item['expired'] or not item['size_in_bytes']
                or run.get('head_branch') != 'main' or run['head_repository_id'] != run['repository_id']):
            continue
        source = api(f"actions/runs/{run['id']}")
        if (source['path'] == '.github/workflows/packages.yml'
                and source['event'] in ('schedule', 'workflow_dispatch')
                and source['conclusion'] == 'success'):
            return True
    return False


def api(path):
    return json.loads(subprocess.check_output(
        ['gh', 'api', f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"], timeout=30))


if __name__ == '__main__':
    state = dict(line.split('=', 1) for line in Path('out/maintenance/hardware.txt').read_text().splitlines())
    recipe = subprocess.check_output(['git', 'ls-tree', 'HEAD', 'packages/hw-zero', 'keys',
                                      '.github/workflows/packages.yml'], text=True, timeout=30)
    name = artifact_name(state, recipe)
    if (state['build'] == 'true' and os.environ.get('REHEARSE') != 'true'
            and os.environ['GITHUB_REF'] == 'refs/heads/main' and retained(api, name)):
        state['build'] = 'false'
        with open(os.environ['GITHUB_STEP_SUMMARY'], 'a') as out:
            print('Reusing', name, file=out)
    for key, value in dict(state, artifact=name).items():
        print(f'{key}={value}')
