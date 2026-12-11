"""Published Atomic Agent CLI smoke in a fresh GitHub-hosted Windows profile, not a GUI test."""
import argparse
import contextlib
import errno
import hashlib
import http.server
import io
import json
import os
import pathlib
import re
import socket
import stat
import subprocess
import tempfile
import threading
import urllib.parse
import urllib.request
import urllib.error
import zipfile

REPOSITORY = 'maxwell2010/atomic-agent'
ROOT = pathlib.Path(__file__).resolve().parents[1]
MAX_ARCHIVE = 128 * 1024 * 1024
MAX_UNPACKED = 256 * 1024 * 1024
ALLOWED_HOSTS = {'api.github.com', 'github.com', 'objects.githubusercontent.com',
                 'release-assets.githubusercontent.com'}
MODEL = 'candy-first-run-mock'


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r'(?:0|[1-9][0-9]{0,4})\.(?:0|[1-9][0-9]{0,4})\.(?:0|[1-9][0-9]{0,4})', value):
        raise ValueError('Expected a stable three-component version')
    return value


def allowed_url(value):
    parsed = urllib.parse.urlsplit(value)
    if parsed.scheme != 'https' or parsed.hostname not in ALLOWED_HOSTS or parsed.port not in (None, 443) or parsed.username is not None or parsed.password is not None or parsed.fragment:
        raise ValueError('Untrusted release URL')
    return value


class ReleaseRedirects(urllib.request.HTTPRedirectHandler):
    max_redirections = 4

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return super().redirect_request(req, fp, code, msg, headers, allowed_url(newurl))


class ReleaseFetchError(ValueError):
    def __init__(self, stage, host, status):
        self.diagnostic = {'stage': stage, 'host': host if host in ALLOWED_HOSTS else 'untrusted',
                           'httpStatus': status}
        super().__init__('Release download failed at ' + stage + ' (' + self.diagnostic['host'] + ', HTTP ' + str(status) + ')')


def fetch(url, limit, *, media_type='application/octet-stream', stage='release-asset'):
    if media_type not in ('application/octet-stream', 'application/vnd.github+json') or stage not in ('release-asset', 'release-metadata', 'publisher-manifest', 'publisher-signature', 'release-archive'):
        raise ValueError('Invalid release fetch media type or stage')
    request = urllib.request.Request(allowed_url(url), headers={'User-Agent': 'Candy-first-run-test/1', 'Accept': media_type})
    try:
        with urllib.request.build_opener(ReleaseRedirects()).open(request, timeout=30) as reply:
            allowed_url(reply.url)
            if int(reply.headers.get('Content-Length', '0')) > limit:
                raise ValueError('Release response exceeds limit')
            data = reply.read(limit + 1)
    except urllib.error.HTTPError as error:
        host = urllib.parse.urlsplit(error.url).hostname
        status = error.code
        error.close()
        raise ReleaseFetchError(stage, host, status) from None
    except urllib.error.URLError:
        raise ReleaseFetchError(stage, urllib.parse.urlsplit(url).hostname, None) from None
    if len(data) > limit:
        raise ValueError('Release response exceeds limit')
    return data


def unique_json(raw):
    def pairs(items):
        out = {}
        for key, value in items:
            if key in out:
                raise ValueError('Duplicate JSON member')
            out[key] = value
        return out
    return json.loads(raw, object_pairs_hook=pairs)


def contained(path, parent):
    path, parent = pathlib.Path(path).resolve(), pathlib.Path(parent).resolve()
    if path == parent or parent not in path.parents:
        raise ValueError('Test path escapes its approved temporary parent')
    return path


def archive_name(name):
    path = pathlib.PurePosixPath(name)
    if not name or not path.parts or len(name) > 400 or path.is_absolute() or path.as_posix() != name or '\\' in name:
        raise ValueError('Unsafe archive path')
    for part in path.parts:
        if part in ('', '.', '..') or part.endswith((' ', '.')) or any(ord(c) < 32 or c in ':<>"|?*' for c in part) or re.match(r'(?i)^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)', part):
            raise ValueError('Unsafe archive path component')
    return name


def verify_archive(raw, expected):
    if len(raw) > MAX_ARCHIVE or len(raw) != expected.get('bytes') or hashlib.sha256(raw).hexdigest() != expected.get('sha256'):
        raise ValueError('Signed archive hash/size mismatch')
    payload, folded, total = {}, set(), 0
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        if len(archive.infolist()) > 2048:
            raise ValueError('Archive file count exceeds limit')
        for info in archive.infolist():
            name = archive_name(info.filename.rstrip('/') if info.is_dir() else info.filename)
            if name.casefold() in folded or stat.S_ISLNK(info.external_attr >> 16) or info.flag_bits & 1:
                raise ValueError('Duplicate, linked or encrypted archive member')
            folded.add(name.casefold())
            if info.is_dir():
                continue
            total += info.file_size
            if info.file_size > 64 * 1024 * 1024 or total > MAX_UNPACKED:
                raise ValueError('Unpacked archive exceeds limit')
            payload[name] = archive.read(info)
    if 'manifest.json' not in payload or len(payload['manifest.json']) > 4 * 1024 * 1024:
        raise ValueError('Internal manifest missing or too large')
    manifest = unique_json(payload['manifest.json'])
    entries = manifest.get('files')
    if manifest.get('format') != 1 or not isinstance(entries, list) or len(entries) > 2048:
        raise ValueError('Invalid internal manifest')
    listed = set()
    for entry in entries:
        name = archive_name(entry.get('path', ''))
        if name in listed or name == 'manifest.json' or name not in payload:
            raise ValueError('Invalid internal manifest member')
        listed.add(name)
        data = payload[name]
        if entry.get('bytes') != len(data) or entry.get('sha256') != hashlib.sha256(data).hexdigest():
            raise ValueError('Internal manifest hash/size mismatch')
    if set(payload) != listed | {'manifest.json'} or 'Candy.exe' not in listed:
        raise ValueError('Archive contains missing or unlisted files')
    return payload


def sanitized_env(work):
    work = pathlib.Path(work).resolve()
    profile, local, roaming, temp = [work / name for name in ('Fresh профиль', 'Local AppData', 'Roaming AppData', 'Child Temp')]
    for path in (profile, local, roaming, temp):
        contained(path, work).mkdir(exist_ok=False)
    system = pathlib.Path(os.environ['SystemRoot'])
    return {'SystemRoot': str(system), 'WINDIR': str(system),
            'PATH': os.pathsep.join([str(system / 'System32'), str(system), str(system / 'System32/Wbem')]),
            'COMSPEC': str(system / 'System32/cmd.exe'), 'USERPROFILE': str(profile),
            'LOCALAPPDATA': str(local), 'APPDATA': str(roaming), 'HOME': str(profile),
            'TEMP': str(temp), 'TMP': str(temp)}


def run_vendor(exe, arguments, env, work):
    require_hosted_windows()
    work = pathlib.Path(work).resolve()
    exe = contained(exe, work)
    if exe.name != 'Candy.exe' or not exe.is_file():
        raise ValueError('Expected verified Candy.exe inside the test directory')
    if not arguments or arguments[0] not in ('--self-check', '--import-only', '--service-check-only') or '--import' in arguments:
        raise ValueError('Only existing non-GUI CLI smoke modes are permitted')
    for key in ('LOCALAPPDATA', 'APPDATA', 'USERPROFILE', 'HOME', 'TEMP', 'TMP'):
        contained(env[key], work)
    result = subprocess.run([str(exe), *arguments], cwd=work, env=env,
                            stdin=subprocess.DEVNULL, capture_output=True, timeout=20,
                            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
    if result.returncode != 0:
        raise ValueError('Published executable returned a failure status')
    return {'exitCode': result.returncode, 'stdoutBytes': len(result.stdout), 'stderrBytes': len(result.stderr)}


@contextlib.contextmanager
def mock_provider():
    observations = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, body, status=200):
            raw = json.dumps(body).encode()
            self.send_response(status)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self):
            observations.append({'method': 'GET', 'path': self.path, 'authorizationPresent': bool(self.headers.get('Authorization'))})
            self.reply({'object': 'list', 'data': [{'id': MODEL, 'object': 'model'}]} if self.path == '/v1/models' else {'status': 'ok'}, 200 if self.path in ('/v1/models', '/health') else 404)

        def do_POST(self):
            length = self.headers.get('Content-Length', '')
            if not length.isdecimal() or int(length) > 8192:
                self.reply({'error': 'bounded request required'}, 400)
                return
            self.rfile.read(int(length))
            observations.append({'method': 'POST', 'path': self.path, 'authorizationPresent': bool(self.headers.get('Authorization'))})
            self.reply({'id': 'mock-first-run', 'object': 'chat.completion', 'model': MODEL,
                        'choices': [{'index': 0, 'message': {'role': 'assistant', 'content': 'CANDY_FIRST_RUN_MOCK_RESPONSE'}, 'finish_reason': 'stop'}]}, 200 if self.path == '/v1/chat/completions' else 404)

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield 'http://127.0.0.1:' + str(server.server_port), observations
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def download_verified(release_version, work):
    prefix = 'AtomicAgent-' + release_version + '-windows-x64'
    metadata = unique_json(fetch('https://api.github.com/repos/' + REPOSITORY + '/releases/tags/v' + release_version, 1024 * 1024, media_type='application/vnd.github+json', stage='release-metadata'))
    if metadata.get('tag_name') != 'v' + release_version or metadata.get('draft') or metadata.get('prerelease'):
        raise ValueError('Expected published stable release')
    assets = {asset['name']: asset['browser_download_url'] for asset in metadata.get('assets', [])}
    manifest_path, signature_path = work / 'publisher.manifest.json', work / 'publisher.manifest.sig'
    manifest_path.write_bytes(fetch(assets[prefix + '.manifest.json'], 65536, media_type='application/octet-stream', stage='publisher-manifest'))
    signature_path.write_bytes(fetch(assets[prefix + '.manifest.sig'], 4096, media_type='application/octet-stream', stage='publisher-signature'))
    key = ROOT / 'updates/trusted-key.xml'
    if re.search(r'<(?:D|P|Q|DP|DQ|InverseQ)>', key.read_text(encoding='utf-8')):
        raise ValueError('Verification requires a public-only key')
    powershell = pathlib.Path(os.environ['SystemRoot']) / 'System32/WindowsPowerShell/v1.0/powershell.exe'
    verification = subprocess.run([str(powershell), '-NoProfile', '-NonInteractive', '-File', str(ROOT / 'updates/crypto.ps1'), '-Mode', 'verify', '-KeyFile', str(key), '-InputFile', str(manifest_path), '-SignatureFile', str(signature_path)], capture_output=True, timeout=20, cwd=work)
    if verification.returncode != 0:
        raise ValueError('Publisher RSA signature verification failed')
    manifest = unique_json(manifest_path.read_bytes())
    expected = manifest.get('archive', {})
    if manifest.get('format') != 1 or manifest.get('repository') != REPOSITORY or manifest.get('version') != release_version or manifest.get('platform') != 'windows-x64' or expected.get('name') != prefix + '.zip':
        raise ValueError('Signed release identity mismatch')
    payload = verify_archive(fetch(assets[prefix + '.zip'], MAX_ARCHIVE, media_type='application/octet-stream', stage='release-archive'), expected)
    folder = work / 'Verified release'
    folder.mkdir()
    for name, raw in payload.items():
        path = contained(folder / name, folder)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(raw)
    return folder / 'Candy.exe', expected


def require_closed_default_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.settimeout(5)
        result = probe.connect_ex(('127.0.0.1', 8089))
    if result not in (errno.ECONNREFUSED, 10061):
        raise ValueError('Default provider port must be verifiably closed before the unconfigured smoke; socketCode=' + str(int(result)))


def default_cli_smoke(exe, release_version, env, work, reports):
    require_closed_default_port()
    default_data = pathlib.Path(env['LOCALAPPDATA']) / 'MintCandy/Candy'
    default_workspace = pathlib.Path(env['USERPROFILE']) / ('Documents/Atomic Agent Projects' if tuple(map(int, release_version.split('.'))) >= (0, 4, 5) else 'Documents/Candy Projects')
    if default_data.exists() or default_workspace.exists():
        raise ValueError('Default-profile smoke must start with absent data and workspace')
    report_path = reports / 'true-default.json'
    process = run_vendor(exe, ['--self-check', '--report', str(report_path)], env, work)
    report = unique_json(report_path.read_bytes())
    observed_workspace = pathlib.Path(report.get('workspace', '')).resolve()
    contained(observed_workspace, pathlib.Path(env['USERPROFILE']) / 'Documents')
    if report.get('native') is not True or report.get('version') != release_version or report.get('provider_ok') is not False or any(report.get(key) != 0 for key in ('chats', 'snapshots', 'trash', 'profiles')) or observed_workspace != default_workspace.resolve() or default_data.exists():
        raise ValueError('True-default missing-provider contract failed')
    if not default_workspace.is_dir() or any(default_workspace.iterdir()):
        raise ValueError('Default workspace was not created as an empty scoped directory')
    return {'name': 'true-default-missing-provider', 'chats': 0, 'providerOk': False,
            'loopback8089VerifiedClosed': True, 'defaultDataCreated': False,
            'workspace': str(observed_workspace), 'configurationOverrides': False, **process}


def cli_smoke(exe, release_version, work):
    env = sanitized_env(work)
    data, projects = work / 'Native data', work / 'Projects проекты'
    if data.exists() or projects.exists():
        raise ValueError('Native data and projects must start absent')
    reports = work / 'CLI reports'
    reports.mkdir()
    outcomes = [default_cli_smoke(exe, release_version, env, work, reports)]
    with mock_provider() as (base, observed):
        flags = ['--data-dir', str(data), '--workspace', str(projects), '--provider', base + '/v1', '--gateway', base, '--model', MODEL]
        for stage, count in [('fresh', 0), ('restart', 1)]:
            if stage == 'restart':
                outcomes.append({'name': 'persist-new-empty-chat', **run_vendor(exe, ['--import-only', *flags], env, work)})
                state = unique_json((data / 'state.json').read_bytes())
                if len(state.get('chats', [])) != 1 or state['chats'][0].get('messages') != [] or state.get('active') != state['chats'][0].get('id') or state.get('snapshots') or state.get('trash') or state.get('prefs', {}).get('profiles') or state.get('config', {}).get('api_key_file'):
                    raise ValueError('Unexpected fresh state or imported history')
                if state['config'].get('provider') != base + '/v1' or state['config'].get('model') != MODEL or pathlib.Path(state['config'].get('workspace', '')).resolve() != projects.resolve():
                    raise ValueError('Fresh state did not persist explicit test configuration')
                before = hashlib.sha256((data / 'state.json').read_bytes()).hexdigest()
            report_path = reports / (stage + '.json')
            process = run_vendor(exe, ['--self-check', *flags, '--report', str(report_path)], env, work)
            report = unique_json(report_path.read_bytes())
            if report.get('native') is not True or report.get('version') != release_version or report.get('chats') != count or report.get('provider_ok') is not True or report.get('snapshots') != 0 or report.get('trash') != 0 or report.get('profiles') != 0 or pathlib.Path(report.get('workspace', '')).resolve() != projects.resolve():
                raise ValueError('Native self-check assertions failed')
            if stage == 'fresh' and data.exists():
                raise ValueError('Initial read-only self-check unexpectedly created native state')
            if stage == 'restart' and hashlib.sha256((data / 'state.json').read_bytes()).hexdigest() != before:
                raise ValueError('Read-only restart self-check changed persisted state')
            outcomes.append({'name': stage + '-self-check', 'chats': count, 'providerOk': True, **process})
        report_path = reports / 'missing-services.json'
        service_data = work / 'Absent services native data'
        process = run_vendor(exe, ['--service-check-only', '--data-dir', str(service_data), '--workspace', str(projects), '--report', str(report_path)], env, work)
        service = unique_json(report_path.read_bytes())
        if service.get('ok') is not False or not service.get('message') or service_data.exists() or (pathlib.Path(env['LOCALAPPDATA']) / 'AtomicAgent').exists():
            raise ValueError('Missing optional installation did not fail gracefully')
        outcomes.append({'name': 'missing-optional-services', 'ok': False, **process})
        if sum(item['path'] == '/v1/models' for item in observed) < 2 or any(item['method'] != 'GET' or item['authorizationPresent'] for item in observed):
            raise ValueError('Unexpected mock provider traffic or authentication')
    return {'checks': outcomes, 'defaultContract': outcomes[0],
            'childPathScope': ['System32', 'WINDIR', 'System32/Wbem'],
            'mockRequests': observed, 'chatCompletionsTested': False,
            'guiTested': False, 'fileToolsTested': False, 'isolatedProfile': True,
            'importedHistory': False, 'newChatCount': 1}


def require_hosted_windows():
    if os.name != 'nt' or os.environ.get('GITHUB_ACTIONS') != 'true' or os.environ.get('RUNNER_OS') != 'Windows' or os.environ.get('RUNNER_ENVIRONMENT') != 'github-hosted':
        raise ValueError('Vendor execution is restricted to GitHub-hosted Windows Actions')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--version', default='0.4.2')
    parser.add_argument('--report-dir', type=pathlib.Path, required=True)
    args = parser.parse_args(argv)
    require_hosted_windows()
    release_version = version(args.version)
    runner_temp = pathlib.Path(os.environ['RUNNER_TEMP']).resolve(strict=True)
    report_dir = contained(args.report_dir, runner_temp)
    report_dir.mkdir(exist_ok=False)
    work = pathlib.Path(tempfile.mkdtemp(prefix='Candy clean профиль ', dir=runner_temp)).resolve()
    contained(work, runner_temp)
    report = {'version': release_version, 'passed': False, 'kind': 'published native CLI fresh-profile smoke',
              'limitations': ['Not a GUI or installer test', 'No live model inference or file-tool CRUD',
                              'GitHub-hosted Windows has preinstalled software; this is not a bare Windows VM certification'],
              'workDirectory': str(work)}
    try:
        exe, archive = download_verified(release_version, work)
        report['publisherSignatureVerified'] = True
        report['archive'] = archive
        report['internalManifestVerified'] = True
        report.update(cli_smoke(exe, release_version, work))
        report['passed'] = True
    except Exception as error:
        report['errorType'] = type(error).__name__
        report['error'] = str(error) if isinstance(error, ValueError) else 'Smoke failed; no captured process output or environment secrets are printed'
        if isinstance(error, ReleaseFetchError):
            report['downloadFailure'] = error.diagnostic
    (report_dir / 'first-run.json').write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    lines = ['## Atomic Agent ' + release_version + ' fresh-profile CLI check', '',
             'Result: ' + ('PASS' if report['passed'] else 'FAIL'), '',
             '- Publisher signature verified: ' + str(report.get('publisherSignatureVerified', False)),
             '- Archive and internal hashes verified: ' + str(report.get('internalManifestVerified', False)),
             '- Isolated Unicode/spaces profile exercised: ' + str(report.get('isolatedProfile', False)),
             '- True default configuration and absent provider exercised: ' + str(bool(report.get('defaultContract'))),
             '- Persisted empty chats: ' + str(report.get('newChatCount', 'not checked')), '',
             'Limits: CLI profile isolation on GitHub-hosted Windows. GUI, installer, live chat, file tools and bare Windows runtime absence are not certified.', '',
             'JSON evidence: `' + str(report_dir / 'first-run.json') + '`', '']
    if report.get('errorType'):
        lines += ['Failure type: ' + report['errorType'], '']
    if report.get('downloadFailure'):
        diagnostic = report['downloadFailure']
        lines += ['Download stage: ' + diagnostic['stage'] + '; host: ' + diagnostic['host'] + '; HTTP: ' + str(diagnostic['httpStatus']), '']
    for check in report.get('checks', []):
        lines += ['- ' + check['name'] + ': exit ' + str(check['exitCode'])]
    summary = '\n'.join(lines)
    (report_dir / 'first-run.md').write_text(summary, encoding='utf-8')
    print(summary)
    print(json.dumps({'passed': report['passed'], 'evidence': report}, ensure_ascii=True))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
