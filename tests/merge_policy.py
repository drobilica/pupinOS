import copy
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import merge_policy as policy


def lock(version='1.0.1', checksum='a', name='memchr', deps=''):
    return f'''version = 4
[[package]]
name = "{name}"
source = "{policy.REGISTRY}"
version = "{version}"
checksum = "{checksum * 64}"
dependencies = [{deps}]
'''


class Policy(unittest.TestCase):
    def test_patch(self):
        self.assertEqual(policy.patch_changes(lock(), lock('1.0.2', 'b')),
                         ['memchr 1.0.1 -> 1.0.2'])

    def test_unsafe(self):
        for new in [lock(), lock('1.0.2'), lock('1.0.0', 'b'), lock('1.1.0', 'b'),
                    lock('2.0.0', 'b'), lock('1.0.2-beta', 'b'), lock('1.0.2', 'b', deps='"cc"'),
                    lock('1.0.2', 'b').replace(policy.REGISTRY, 'git+https://example.org'),
                    lock('1.0.2', 'b', name='crypto-bigint'), lock('1.0.2', 'b') + '[[package]]\n']:
            with self.subTest(new=new), self.assertRaises(policy.Hold):
                policy.patch_changes(lock(), new)
        with self.assertRaises(policy.Hold):
            policy.patch_changes(lock(name='crypto-bigint'), lock('1.0.2', 'b', 'crypto-bigint'))

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.output = Path(self.tmp.name) / 'output'
        self.event = Path(self.tmp.name) / 'event'
        self.repo = 'owner/test'
        self.run = dict(path='.github/workflows/build.yml', event='pull_request', id=1,
                        run_attempt=1, run_started_at='2026-12-17T00:00:00Z', actor=dict(login=policy.BOT), conclusion='success',
                        head_repository=dict(full_name=self.repo), head_sha='head',
                        head_branch='dependabot/cargo/utilities')
        self.pr = dict(state='open', draft=False, number=2, user=self.run['actor'],
                       base=dict(ref='main', sha='base'), merge_commit_sha='merge',
                       head=dict(repo=self.run['head_repository'], sha='head', ref=self.run['head_branch']),
                       mergeable_state='clean', requested_reviewers=[], requested_teams=[], labels=[])
        self.jobs = [dict(name=name, conclusion='success')
                     for name in ('test', 'image', 'patch audit merge')]
        self.jobs.insert(0, dict(name='changes', conclusion='success',
                                 steps=[dict(name='Eligible for automatic merge merge', conclusion='success')]))
        self.files = 'pupin-system/Cargo.lock'
        self.reviews = []
        self.artifacts = []

    def verify(self, files=None):
        self.event.write_text(json.dumps(dict(workflow_run=self.run)))
        responses = {'commits/head/pulls': [self.pr], 'pulls/2': self.pr,
                     'pulls/2/reviews': self.reviews,
                     'actions/runs/1/artifacts?per_page=100': dict(artifacts=self.artifacts),
                     'actions/runs/1/attempts/1/jobs?per_page=100': dict(jobs=self.jobs)}
        git = ['base', '', 'merge', 'base head', '1', self.files, '100644 blob a',
               '100644 blob b', lock(), lock('1.0.2', 'b')]
        if files:
            git = git[:5] + ['\0'.join(files)]
            for contents in files.values():
                git.extend(['100644 blob a', '100644 blob b', *contents])
        with patch.dict(os.environ, GITHUB_EVENT_PATH=str(self.event),
                        GITHUB_REPOSITORY=self.repo, GITHUB_OUTPUT=str(self.output)), \
                patch.object(policy, 'git', side_effect=git), \
                patch.object(policy, 'api', side_effect=responses.__getitem__):
            policy.verify()

    def test_green(self):
        self.verify()
        self.assertIn('merge=merge', self.output.read_text())

    def test_review(self):
        original = self.pr
        for field, value in [('draft', True), ('labels', [{'name': 'Hold'}]),
                             ('user', {'login': 'someone'}), ('mergeable_state', 'blocked'),
                             ('merge_commit_sha', 'different')]:
            self.pr = copy.deepcopy(original)
            self.pr[field] = value
            with self.subTest(field=field), self.assertRaises(policy.Hold):
                self.verify()
        self.pr = original
        self.reviews = [{}]
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_missing_or_stale(self):
        for job in self.jobs:
            job['conclusion'] = 'skipped'
            with self.assertRaises(policy.Hold):
                self.verify()
            job['conclusion'] = 'success'
        self.jobs[-1]['name'] = 'patch audit stale'
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_mixed_diff(self):
        self.files += '\0.github/workflows/build.yml'
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_whitespace(self):
        output = ' firstboot/Cargo.lock\0firstboot/Cargo.lock\0'
        with patch.object(policy.subprocess, 'check_output', return_value=output.encode()):
            self.files = policy.git('diff')
        self.assertEqual(self.files, output)
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_held_by_policy(self):
        self.jobs[0]['steps'][0]['conclusion'] = 'skipped'
        with self.assertRaises(policy.Hold):
            self.verify()

    def sdk_files(self, version='1.1.4'):
        def pair(tag, sha, legacy=False):
            source = f'git+{policy.SDK_URL}?tag=v{tag}#{sha * 40}'
            manifest = '[dependencies]\n' + ''.join(
                f'{name} = {{git="{policy.SDK_URL}",tag="v{tag}"}}\n' for name in ['engine', 'gfx'])
            packages = ''.join(f'[[package]]\nname="{name}"\nversion="{("0.1.0" if legacy else tag)}"\n'
                               f'source="{source}"\n' for name in ['engine', 'gfx'])
            return manifest, packages
        result = {}
        for project, old in [('megalinkd', '0.19.1'), ('pupin-system', '1.1.0')]:
            previous = pair(old, 'a', project == 'megalinkd')
            for ext, data in zip(['toml', 'lock'], zip(previous, pair(version, 'b'))):
                result[f'{project}/Cargo.{ext}'] = data
        return result

    def test_sdk_versions(self):
        for tag in ['1.1.4', '1.2.0', '2.0.0', '10.0.0']:
            self.assertEqual(policy.sdk_changes(self.sdk_files(tag)), 'v' + tag)
        for tag in ['1.1.0', '1.0.9', '1.3.0-beta', '1.2.03']:
            with self.assertRaises(policy.Hold):
                policy.sdk_changes(self.sdk_files(tag))

    def test_sdk_atomic(self):
        files = self.sdk_files()
        del files['pupin-system/Cargo.toml']
        with self.assertRaises(policy.Hold):
            policy.sdk_changes(files)
        for ext, change in [('toml', lambda s: s.replace('v1.1.4', 'v0.19.1', 1)),
                            ('toml', lambda s: s + 'other="1"\n'),
                            ('toml', lambda s: s.replace('github.com', 'example.org')),
                            ('lock', lambda s: s.replace('b' * 40, 'c' * 40)),
                            ('lock', lambda s: s + lock().split("\n", 1)[1])]:
            files = self.sdk_files()
            path = 'megalinkd/Cargo.' + ext
            old, new = files[path]
            files[path] = old, change(new)
            with self.assertRaises(policy.Hold):
                policy.sdk_changes(files)

    def test_sdk_origin(self):
        self.assertTrue(policy.origin_allowed('owner', 'sdk-sync/v2.0.0', self.repo))
        self.assertFalse(policy.origin_allowed('other', 'sdk-sync/v2.0.0', self.repo))
        self.assertFalse(policy.origin_allowed('owner', 'dependabot/cargo/foo', self.repo))
        self.run['actor']['login'] = 'owner'
        self.run['head_branch'] = self.pr['head']['ref'] = 'sdk-sync/v2.0.0'
        with self.assertRaisesRegex(policy.Hold, 'SDK-only'):
            self.verify()

    def test_sdk_integration_required(self):
        files = self.sdk_files()
        self.run['actor']['login'] = 'owner'
        self.run['head_branch'] = self.pr['head']['ref'] = 'sdk-sync/v1.1.4'
        self.jobs[1]['steps'] = [dict(name='SDK integration', conclusion='skipped')]
        with self.assertRaisesRegex(policy.Hold, 'missing SDK integration'):
            self.verify(files)
        self.jobs[1]['steps'][0]['conclusion'] = 'success'
        self.verify(files)
        self.assertIn('merge=merge', self.output.read_text())

    def action_files(self):
        old = '      - uses: actions/checkout@' + 'a' * 40 + ' # v5.1.0'
        new = '      - uses: actions/checkout@' + 'b' * 40 + ' # v7.0.1'
        return {path: (old, new) for path in sorted(policy.WORKFLOWS)}

    def test_actions(self):
        files = self.action_files()
        with patch.object(policy.dependencies, 'verify_action') as check:
            policy.action_changes(files)
            check.assert_called_once_with('actions/checkout', 'b' * 40, 'v7.0.1')
        with patch.object(policy.dependencies, 'verify_action', side_effect=ValueError('too recent')):
            with self.assertRaises(ValueError):
                policy.action_changes(files)

    def test_preserve_workflow_bytes(self):
        with patch.object(policy.subprocess, 'check_output', return_value=b'example\r\n\n'):
            self.assertEqual(policy.git('show', 'base:workflow'), 'example\r\n\n')

    def test_action_substitution(self):
        path = '.github/workflows/build.yml'
        for change in [lambda s: s + '\n      - run: echo injected', lambda s: s.replace('actions/', 'other/'),
                       lambda s: s.replace('v7', 'v4'), lambda s: s.replace('b' * 40, 'c' * 40),
                       lambda s: s.replace('b' * 40, 'main'), lambda s: '  ' + s]:
            files = self.action_files()
            old, new = files[path]
            files[path] = old, change(new)
            with self.assertRaises(policy.Hold):
                policy.action_changes(files)

    def test_action_run(self):
        self.run['head_branch'] = self.pr['head']['ref'] = 'dependabot/github_actions/actions-abc'
        files = self.action_files()
        with patch.object(policy.dependencies, 'verify_action'):
            with self.assertRaisesRegex(policy.Hold, 'missing workflow checks'):
                self.verify(files)
            self.jobs.extend(dict(name=n, conclusion='success') for n in policy.PROBES)
            self.artifacts = [dict(name=n, expired=False, size_in_bytes=1, created_at='2026-12-17T00:01:00Z')
                              for n in ['hardware-review', 'upstream-report', 'pupinOS-zero', 'rustsec']]
            self.verify(files)
            self.artifacts[0]['created_at'] = '2026-12-16T00:00:00Z'
            with self.assertRaisesRegex(policy.Hold, 'missing workflow artifacts'):
                self.verify(files)
            self.artifacts[0].update(expired=True, created_at='2026-12-17T00:01:00Z')
            with self.assertRaisesRegex(policy.Hold, 'missing workflow artifacts'):
                self.verify(files)
            with self.assertRaisesRegex(policy.Hold, 'unexpected files'):
                self.verify()

    def test_fork(self):
        self.run['head_repository'] = {'full_name': 'other/fork'}
        with self.assertRaises(policy.Hold):
            self.verify()


if __name__ == '__main__':
    unittest.main()
