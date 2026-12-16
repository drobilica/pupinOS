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
                        run_attempt=1, actor=dict(login=policy.BOT), conclusion='success',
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

    def verify(self):
        self.event.write_text(json.dumps(dict(workflow_run=self.run)))
        responses = {'commits/head/pulls': [self.pr], 'pulls/2': self.pr,
                     'pulls/2/reviews': self.reviews,
                     'actions/runs/1/attempts/1/jobs?per_page=100': dict(jobs=self.jobs)}
        git = ['base', '', 'merge', 'base head', '1', self.files, '100644 blob a',
               '100644 blob b', lock(), lock('1.0.2', 'b')]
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
        with patch.object(policy.subprocess, 'check_output', return_value=output):
            self.files = policy.git('diff')
        self.assertEqual(self.files, output)
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_held_by_policy(self):
        self.jobs[0]['steps'][0]['conclusion'] = 'skipped'
        with self.assertRaises(policy.Hold):
            self.verify()

    def test_sdk(self):
        def files(version, sha):
            url = policy.SDK_URL
            return {'pupin-system/Cargo.toml': f'[dependencies]\npupin-engine = {{git="{url}",tag="v{version}"}}',
                    'pupin-system/Cargo.lock': f'[[package]]\nname="pupin-engine"\nversion="{version}"\n'
                                               f'source="git+{url}?tag=v{version}#{sha * 40}"'}

        old = files('1.1.0', 'a')
        for version in ['1.1.4', '1.2.0', '1.1.0', '2.0.0']:
            new = files(version, 'b')
            pair = {k: (old[k], new[k]) for k in old}
            if version == '1.1.4':
                self.assertIn('v1.1.4', policy.sdk_changes(pair))
                path = 'pupin-system/Cargo.toml'
                pair[path] = (old[path], new[path] + '\nother="1"')
            with self.assertRaises(policy.Hold):
                policy.sdk_changes(pair)

    def test_fork(self):
        self.run['head_repository'] = {'full_name': 'other/fork'}
        with self.assertRaises(policy.Hold):
            self.verify()


if __name__ == '__main__':
    unittest.main()
