from datetime import datetime, timezone
from email.utils import format_datetime
import gzip
import hashlib
import sys
from pathlib import Path
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import upstream as u
import hardware_review as review

ABI = '6.18.65+rpt-rpi-v8'
M5 = 'a' * 40
PI = [dict(Package='linux-' + kind + '-' + ABI, Version='1:6.18.65-1+rpt1')
      for kind in ('image', 'headers')]
META = dict(Package='pupinos-kernel-zero', Version='1',
            Depends=f'linux-image-{ABI} (= 1:6.18.65-1+rpt1), pupinos-hw-zero-{ABI} (>= 1)')
HW = {'Package': 'pupinos-hw-zero-' + ABI, 'Version': '1-4', 'X-M5-Commit': M5}


class Resolve(unittest.TestCase):
    def test_reuse(self):
        state = dict(u.kernel(PI), m5=M5)
        name = review.artifact_name(state, 'recipe')
        self.assertNotEqual(name, review.artifact_name(state, 'changed'))
        for key in state:
            self.assertNotEqual(name, review.artifact_name(dict(state, **{key: 'other'}), 'recipe'))
        run = dict(id=1, head_branch='main', head_repository_id=1, repository_id=1)
        item = dict(name=name, workflow_run=run, expired=False, size_in_bytes=1)
        source = dict(path='.github/workflows/packages.yml', event='schedule', conclusion='success')
        def api(path):
            return source if path == 'actions/runs/1' else dict(artifacts=[item])
        self.assertTrue(review.retained(api, name))
        for target, change in [(item, dict(expired=True)), (source, dict(conclusion='failure')),
                               (source, dict(event='pull_request')), (run, dict(head_branch='other'))]:
            with patch.dict(target, change):
                self.assertFalse(review.retained(api, name))

    def test_matched_and_changed(self):
        state = u.kernel(PI)
        self.assertEqual(u.compare(state, [META, HW], M5)['build'], 'false')
        self.assertEqual(u.compare(state, [META, HW], 'b' * 40)['build'], 'true')
        self.assertEqual(u.compare(dict(state, kver='2'), [META, HW], M5)['build'], 'true')

    def test_unavailable_is_not_a_change(self):
        with patch.object(u, 'archive', side_effect=[PI, OSError('unavailable')]), \
                patch.object(u, 'run') as run, self.assertRaises(OSError):
            u.main()
        run.assert_not_called()
        for data in ([], [META], [HW]):
            with self.assertRaises(ValueError):
                u.compare(u.kernel(PI), data, M5)

    def test_new_kernel_still_needs_complete_baseline(self):
        for data in ([META], [dict(META, Depends='broken'), HW],
                     [META, dict(HW, Version='0')]):
            with self.assertRaises(ValueError):
                u.compare(dict(u.kernel(PI), kver='2'), data, M5)

    def test_version_order(self):
        self.assertEqual(u.newest([dict(HW, Version='1-4~rc1'), HW], HW['Package']), HW)
        with self.assertRaises(ValueError):
            u.kernel([PI[0], dict(PI[1], Version='2')])

    def test_security_suite(self):
        now = datetime.now(timezone.utc)
        path = 'main/binary-arm64/Packages.xz'
        data = u.lzma.compress(b'Package: example\nVersion: 2\n')
        release = (f'Codename: trixie-security\nArchitectures: arm64\nDate: {format_datetime(now)}\n'
                   f'SHA256:\n {hashlib.sha256(data).hexdigest()} {len(data)} {path}')
        self.assertEqual(u.decode(release, data, now, 'trixie-security', path)[0]['Version'], '2')
        with self.assertRaises(ValueError):
            u.decode(release, data, now, 'trixie', path)

    def test_index_integrity(self):
        now = datetime.now(timezone.utc)
        data = gzip.compress(b'Package: test\nVersion: 1\n')
        release = (f'Codename: trixie\nArchitectures: arm64\nDate: {format_datetime(now)}\nSHA256:\n {hashlib.sha256(data).hexdigest()}'
                   f' {len(data)} main/binary-arm64/Packages.gz')
        self.assertEqual(u.decode(release, data, now)[0]['Package'], 'test')
        with self.assertRaises(ValueError):
            u.decode(release, data + b'x', now)
        with self.assertRaises(ValueError):
            u.decode(release.replace('trixie', 'other'), data, now)
        with self.assertRaises(ValueError):
            u.decode(release, data, now + u.timedelta(days=35))


if __name__ == '__main__':
    unittest.main()
