from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import dependencies as policy


class Dependencies(unittest.TestCase):
    def setUp(self):
        self.now = datetime.now(timezone.utc)
        self.crate = dict(name='memchr', version='1.1.1', checksum='a' * 64, source=policy.REGISTRY)
        self.release = dict(checksum='a' * 64, yanked=False, published_by={'id': 10})
        self.versions = {'1.1.0': {'published_by': {'id': 10}}, '1.1.1': self.release}

    def result(self, age, build=False, previous=('1.1.0',), approvals=()):
        self.release['created_at'] = (self.now - timedelta(days=age)).isoformat()
        with patch.object(policy, 'versions', return_value=self.versions):
            return policy.inspect_crate(self.crate, previous, build, approvals)

    def test_sdk_alignment(self):
        import tempfile
        import shutil
        policy.sdk_alignment()
        with tempfile.TemporaryDirectory() as tmp:
            for project in ('megalinkd', 'pupin-system'):
                folder = Path(tmp) / project
                folder.mkdir()
                for filename in ('Cargo.toml', 'Cargo.lock'):
                    shutil.copyfile(Path(project) / filename, folder / filename)
            lock = folder / 'Cargo.lock'
            import re
            original = lock.read_text()
            lock.write_text(re.sub(r'#[a-f0-9]{40}', '#' + '0' * 40, original))
            with self.assertRaises(ValueError):
                policy.sdk_alignment(Path(tmp))
            lock.write_text(original)
            manifest = folder / 'Cargo.toml'
            manifest.write_text(manifest.read_text().replace('tag = "v', 'tag = "v9'))
            with self.assertRaises(ValueError):
                policy.sdk_alignment(Path(tmp))

    def test_ordinary(self):
        self.assertEqual(self.result(6.999), 'wait')
        self.assertEqual(self.result(7), 'pass')
        self.assertEqual(self.result(7, previous=[]), 'review')

    def test_failed_push_is_not_a_baseline(self):
        current = [self.crate]
        before = {policy.identity(self.crate)}
        self.assertEqual(policy.candidates(current, before, set()), current)
        self.assertEqual(policy.candidates(current, before, before), [])
        self.assertEqual(policy.candidates(current, set(), before), current)

    def test_publisher(self):
        self.versions['1.0.0'] = {'published_by': {'id': 20}}
        self.assertEqual(self.result(31, previous=['1.0.0', '1.1.0']), 'review')
        for publisher in [None, {'id': 20}]:
            self.release['published_by'] = publisher
            self.assertEqual(self.result(31), 'review')

    def test_build(self):
        self.crate["name"] = "helper"
        self.assertEqual(self.result(6.999, True), 'wait')
        self.assertEqual(self.result(7, True), 'review')
        self.crate['name'] = 'serde_derive'
        self.assertEqual(self.result(7, True), 'pass')

    def test_crypto(self):
        self.crate['name'] = 'crypto-bigint'
        self.assertEqual(self.result(29.99, True), 'wait')
        self.assertEqual(self.result(30, True), 'review')

    def test_exception(self):
        approval = dict(self.crate, advisory='RUSTSEC-2026-0001', expires=self.now + timedelta(days=1))
        self.assertEqual(self.result(1, approvals=[approval]), 'review')
        for change in [dict(version='1.1.2'), dict(checksum='b' * 64), dict(expires=self.now)]:
            self.assertEqual(self.result(1, approvals=[approval | change]), 'wait')
        self.release['yanked'] = True
        with self.assertRaises(ValueError):
            self.result(1, approvals=[approval])

    def test_bad_metadata(self):
        for change in [dict(yanked=True), dict(checksum='b' * 64)]:
            with patch.dict(self.release, change), self.assertRaises(ValueError):
                self.result(50)
        with patch.object(policy, 'versions', return_value={}), self.assertRaises(KeyError):
            policy.inspect_crate(self.crate, [], False)

    def test_metadata(self):
        packages = [dict(id=n, name=n, version='1', targets=[dict(kind=[n])])
                    for n in ('custom-build', 'proc-macro', 'helper', 'nested', 'lib')]
        nodes = [dict(id=p['id'], deps=[]) for p in packages]
        nodes[0]['deps'] = [dict(pkg='helper', dep_kinds=[dict(kind='build')])]
        nodes[2]['deps'] = [dict(pkg='nested', dep_kinds=[dict(kind=None)])]
        self.assertEqual(policy.build_code(dict(packages=packages, resolve=dict(nodes=nodes))),
                         {('custom-build', '1'), ('proc-macro', '1'), ('helper', '1'), ('nested', '1')})

    def test_action(self):
        with self.assertRaises(ValueError):
            policy.action_pins('  - uses: actions/checkout@v5')
        sha = 'a' * 40
        self.assertEqual(policy.action_pins(f'  - uses: actions/cache/save@{sha} # v1.2.3'),
                         {('actions/cache', sha, 'v1.2.3')})
        with patch.object(policy, 'github', return_value={'object': {'type': 'commit', 'sha': 'other'}}):
            with self.assertRaises(ValueError):
                policy.check_tag('repo', 'v1.2.3', sha)

    def test_sdk_requires_arm(self):
        for label, allowed in [('ubuntu-26.04-arm', True), ('ubuntu-24.04', False)]:
            policy.sdk_ci.cache_clear()
            run = dict(head_branch='v1.2.3', head_sha='abc', conclusion='success', id=1)
            step = dict(name='Run cargo test --workspace --locked', conclusion='success')
            job = dict(name='test', conclusion='success', labels=[label], steps=[step])
            with patch.object(policy, 'check_tag'), patch.object(policy, 'github',
                    side_effect=[dict(workflow_runs=[run]), dict(jobs=[job])]):
                self.assertEqual(policy.sdk_ci('v1.2.3', 'abc'), allowed)

    def test_sdk_requires_tag_tests(self):
        with patch.object(policy, 'check_tag'), patch.object(policy, 'github',
                return_value={'workflow_runs': [dict(head_branch='main', head_sha='a', conclusion='success')]}):
            self.assertFalse(policy.sdk_ci('v1.2.3', 'a'))


if __name__ == '__main__':
    unittest.main()
