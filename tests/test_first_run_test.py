"""Synthetic first-run verifier tests. Never execute the vendor executable."""
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import stat
import subprocess
import tempfile
import unittest
import urllib.request
import urllib.error
import zipfile
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('first_run_under_test', ROOT / 'tools/first_run_test.py')
first = importlib.util.module_from_spec(spec)
spec.loader.exec_module(first)


def archive(extra=None, tamper=False):
    files = {'Candy.exe': b'MZ synthetic fixture, never executed'}
    if extra:
        files.update(extra)
    manifest = {'format': 1, 'files': [{'path': name, 'sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data)} for name, data in files.items()]}
    if tamper:
        manifest['files'][0]['sha256'] = '0' * 64
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w') as bundle:
        for name, data in files.items():
            bundle.writestr(name, data)
        bundle.writestr('manifest.json', json.dumps(manifest))
    raw = output.getvalue()
    return raw, {'bytes': len(raw), 'sha256': hashlib.sha256(raw).hexdigest()}


class FirstRunVerifierTests(unittest.TestCase):
    def test_metadata_and_asset_accept_headers_reach_http_opener(self):
        with patch.object(first.urllib.request, 'build_opener') as builder:
            reply = builder.return_value.open.return_value.__enter__.return_value
            reply.url = 'https://api.github.com/repos/fixture/releases'
            reply.headers = {}
            reply.read.return_value = b'{}'
            first.fetch(reply.url, 1024, media_type='application/vnd.github+json', stage='release-metadata')
            request = builder.return_value.open.call_args.args[0]
            self.assertEqual(request.get_header('Accept'), 'application/vnd.github+json')
            reply.url = 'https://github.com/fixture/releases/download/asset.zip'
            first.fetch(reply.url, 1024, media_type='application/octet-stream', stage='release-archive')
            request = builder.return_value.open.call_args.args[0]
            self.assertEqual(request.get_header('Accept'), 'application/octet-stream')

    def test_http_diagnostics_never_include_query_auth_or_body(self):
        private_marker = 'SYNTHETIC_QUERY_MARKER'
        url = 'https://api.github.com/releases?token=' + private_marker
        error = urllib.error.HTTPError(url, 415, 'not printed ' + private_marker,
                                       {'Authorization': private_marker}, io.BytesIO(private_marker.encode()))
        with patch.object(first.urllib.request, 'build_opener') as builder:
            builder.return_value.open.side_effect = error
            with self.assertRaises(first.ReleaseFetchError) as caught:
                first.fetch(url, 1024, media_type='application/vnd.github+json', stage='release-metadata')
        self.assertEqual(caught.exception.diagnostic, {'stage': 'release-metadata', 'host': 'api.github.com', 'httpStatus': 415})
        self.assertNotIn(private_marker, str(caught.exception) + json.dumps(caught.exception.diagnostic))

    def test_version_and_tls_allowlist(self):
        self.assertEqual(first.version('0.3.1'), '0.3.1')
        for value in ['latest', '0.03.1', '0.3.1/../x', 'v0.3.1', '0.3.1;whoami']:
            with self.assertRaises(ValueError):
                first.version(value)
        first.allowed_url('https://release-assets.githubusercontent.com/asset?signature=fixture')
        for value in ['http://github.com/x', 'https://github.com.evil.invalid/x', 'https://user:pass@github.com/x', 'https://github.com:444/x', 'https://example.invalid/x']:
            with self.assertRaises(ValueError):
                first.allowed_url(value)

    def test_signature_archive_and_internal_hashes_fail_closed(self):
        raw, expected = archive()
        self.assertIn('Candy.exe', first.verify_archive(raw, expected))
        with self.assertRaises(ValueError):
            first.verify_archive(raw + b'x', expected)
        raw, expected = archive(tamper=True)
        with self.assertRaises(ValueError):
            first.verify_archive(raw, expected)
        with self.assertRaises(ValueError):
            first.unique_json('{"files":[],"files":[]}')

    def test_archive_paths_and_links_rejected(self):
        for name in ['../outside', '/absolute', 'folder/../outside', 'file:stream', 'CON.txt', 'x\\outside', 'dot./file', 'a//file']:
            with self.subTest(name=name), self.assertRaises(ValueError):
                first.verify_archive(*archive({name: b'fixture'}))
        with self.assertRaises(ValueError):
            first.verify_archive(*archive({'candy.EXE': b'case duplicate'}))
        output = io.BytesIO()
        with zipfile.ZipFile(output, 'w') as bundle:
            member = zipfile.ZipInfo('link')
            member.external_attr = (stat.S_IFLNK | 0o777) << 16
            bundle.writestr(member, 'outside')
        raw = output.getvalue()
        with self.assertRaises(ValueError):
            first.verify_archive(raw, {'bytes': len(raw), 'sha256': hashlib.sha256(raw).hexdigest()})

    def test_bad_publisher_signature_stops_before_archive_or_execution(self):
        prefix = 'AtomicAgent-0.3.1-windows-x64'
        metadata = {'tag_name': 'v0.3.1', 'draft': False, 'prerelease': False,
                    'assets': [{'name': prefix + suffix, 'browser_download_url': 'https://github.com/fixture' + suffix}
                               for suffix in ['.manifest.json', '.manifest.sig', '.zip']]}
        with tempfile.TemporaryDirectory() as name:
            work = pathlib.Path(name)
            failure = subprocess.CompletedProcess([], 1, stdout=b'', stderr=b'not printed')
            with patch.dict(os.environ, {'SystemRoot': str(work / 'Windows')}), patch.object(first, 'fetch', side_effect=[json.dumps(metadata).encode(), b'{}', b'bad-signature']) as fetch, patch.object(first.subprocess, 'run', return_value=failure):
                with self.assertRaisesRegex(ValueError, 'signature'):
                    first.download_verified('0.3.1', work)
                self.assertEqual(fetch.call_count, 3)
                self.assertEqual(fetch.call_args_list[0].kwargs, {'media_type': 'application/vnd.github+json', 'stage': 'release-metadata'})
                self.assertEqual(fetch.call_args_list[1].kwargs['media_type'], 'application/octet-stream')
                self.assertFalse((work / 'Verified release').exists())

    def test_child_environment_contains_no_host_credentials(self):
        with tempfile.TemporaryDirectory() as name:
            work = pathlib.Path(name)
            with patch.dict(os.environ, {'SystemRoot': str(work / 'Windows'), 'API_KEY': 'synthetic-only', 'GH_TOKEN': 'synthetic-only', 'LOCALAPPDATA': str(work / 'old-profile')}):
                env = first.sanitized_env(work)
            self.assertNotIn('API_KEY', env)
            self.assertNotIn('GH_TOKEN', env)
            self.assertNotIn('old-profile', str(env))
            self.assertEqual(env['PATH'].split(os.pathsep), [str(work / 'Windows/System32'), str(work / 'Windows'), str(work / 'Windows/System32/Wbem')])
            for key in ['LOCALAPPDATA', 'APPDATA', 'USERPROFILE', 'HOME', 'TEMP', 'TMP']:
                self.assertIn(work.resolve(), pathlib.Path(env[key]).parents)
            with self.assertRaises(ValueError):
                first.contained(work.parent / 'outside', work)

    def test_only_mocked_vendor_cli_is_called_with_timeout(self):
        with tempfile.TemporaryDirectory() as name:
            work = pathlib.Path(name)
            exe = work / 'Candy.exe'
            exe.write_bytes(b'Not a real executable')
            with patch.dict(os.environ, {'SystemRoot': str(work / 'Windows')}):
                env = first.sanitized_env(work)
            fake = subprocess.CompletedProcess([], 0, stdout=b'fixture', stderr=b'')
            with patch.object(first, 'require_hosted_windows'), patch.object(first.subprocess, 'run', return_value=fake) as run:
                self.assertEqual(first.run_vendor(exe, ['--self-check'], env, work)['exitCode'], 0)
                self.assertEqual(run.call_args.kwargs['timeout'], 20)
                self.assertEqual(run.call_args.kwargs['env'], env)
                self.assertTrue(run.call_args.kwargs['capture_output'])
                with self.assertRaises(ValueError):
                    first.run_vendor(exe, ['--import-only', '--import', 'old-history.json'], env, work)
            with patch.dict(os.environ, {'GITHUB_ACTIONS': 'false'}), self.assertRaises(ValueError):
                first.require_hosted_windows()

    def test_true_default_uses_no_configuration_overrides(self):
        for reachable in (False, True):
            with self.subTest(provider_reachable=reachable), tempfile.TemporaryDirectory() as name:
                work = pathlib.Path(name)
                reports = work / 'Reports'
                reports.mkdir()
                with patch.dict(os.environ, {'SystemRoot': str(work / 'Windows')}):
                    env = first.sanitized_env(work)
                workspace = pathlib.Path(env['USERPROFILE']) / 'Documents/Candy Projects'

                def fake_vendor(exe, arguments, child_env, child_work):
                    self.assertEqual(arguments, ['--self-check', '--report', str(reports / 'true-default.json')])
                    self.assertEqual(child_env, env)
                    workspace.mkdir(parents=True)
                    report = {'native': True, 'version': '0.3.1', 'provider_ok': reachable,
                              'chats': 0, 'snapshots': 0, 'trash': 0, 'profiles': 0,
                              'workspace': str(workspace)}
                    (reports / 'true-default.json').write_text(json.dumps(report))
                    return {'exitCode': 0, 'stdoutBytes': 0, 'stderrBytes': 0}

                with patch.object(first, 'require_closed_default_port') as closed, patch.object(first, 'run_vendor', side_effect=fake_vendor):
                    if reachable:
                        with self.assertRaisesRegex(ValueError, 'missing-provider contract'):
                            first.default_cli_smoke(work / 'Candy.exe', '0.3.1', env, work, reports)
                    else:
                        result = first.default_cli_smoke(work / 'Candy.exe', '0.3.1', env, work, reports)
                        self.assertFalse(result['configurationOverrides'])
                        self.assertFalse(result['defaultDataCreated'])
                        self.assertTrue(result['loopback8089VerifiedClosed'])
                    closed.assert_called_once()

    def test_default_port_must_be_refused_not_busy_or_uncertain(self):
        with patch.object(first.socket, 'socket') as factory:
            probe = factory.return_value.__enter__.return_value
            probe.connect_ex.return_value = first.errno.ECONNREFUSED
            first.require_closed_default_port()
            probe.settimeout.assert_called_once_with(5)
            probe.connect_ex.assert_called_once_with(('127.0.0.1', 8089))
            for value in (0, first.errno.ETIMEDOUT, first.errno.EACCES):
                probe.connect_ex.return_value = value
                with self.assertRaisesRegex(ValueError, 'socketCode=' + str(value) + '$'):
                    first.require_closed_default_port()

    def test_local_mock_catalog_and_static_chat_response(self):
        with first.mock_provider() as (base, observed):
            with urllib.request.urlopen(base + '/v1/models', timeout=3) as reply:
                self.assertEqual(json.load(reply)['data'][0]['id'], first.MODEL)
            request = urllib.request.Request(base + '/v1/chat/completions', data=b'{}', headers={'Content-Type': 'application/json'})
            with urllib.request.urlopen(request, timeout=3) as reply:
                self.assertEqual(json.load(reply)['choices'][0]['message']['content'], 'CANDY_FIRST_RUN_MOCK_RESPONSE')
            self.assertFalse(any(item['authorizationPresent'] for item in observed))


if __name__ == '__main__':
    unittest.main()
