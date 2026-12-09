"""Validated deployment settings. Public projection never includes upstream details."""
import ipaddress
import os
import re
import urllib.parse

def load_config(env=None):
    env = os.environ if env is None else env
    def text(key, default, limit):
        value = env.get(key, default)
        if not isinstance(value, str) or not value.strip() or len(value) > limit or any(ord(c) < 32 or ord(c) == 127 for c in value):
            raise ValueError('Invalid ' + key)
        return value.strip()
    model = text('MODEL_ID', 'local-model', 128)
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:/-]*', model):
        raise ValueError('Invalid MODEL_ID')
    label = text('MODEL_LABEL', 'Local Model', 120)
    root = text('WORKSPACE_ROOT', '/workspace', 240)
    if not (re.match(r'^[A-Za-z]:[\\/]', root) or root.startswith('/') and not root.startswith('//')) or any(p in ('.', '..') for p in re.split(r'[\\/]', root)):
        raise ValueError('WORKSPACE_ROOT must be an absolute display path')
    backend = text('EXECUTION_BACKEND', 'disabled', 16)
    if backend not in ('docker', 'disabled'):
        raise ValueError('EXECUTION_BACKEND must be docker or disabled')
    browser = text('BROWSER_ENABLED', 'false', 5)
    if browser not in ('true', 'false'):
        raise ValueError('BROWSER_ENABLED must be true or false')
    host = text('UPSTREAM_HOST', 'model-provider', 253)
    try:
        ipaddress.ip_address(host)
    except ValueError:
        if not re.fullmatch(r'[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?', host) or any(not p or len(p) > 63 or p.startswith('-') or p.endswith('-') for p in host.split('.')):
            raise ValueError('Invalid UPSTREAM_HOST')
    port = text('UPSTREAM_PORT', '8080', 5)
    if not port.isascii() or not port.isdigit() or not 1 <= int(port) <= 65535:
        raise ValueError('Invalid UPSTREAM_PORT')
    base = text('PROVIDER_BASE_URL', 'http://' + ('['+host+']' if ':' in host else host) + ':' + port + '/v1', 2048)
    parsed = urllib.parse.urlsplit(base)
    if parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment or any(x in base for x in ('\\',' ', '\t')):
        raise ValueError('Invalid PROVIDER_BASE_URL')
    try:
        provider_port = parsed.port if parsed.port is not None else (443 if parsed.scheme == 'https' else 80)
    except ValueError:
        raise ValueError('Invalid provider port') from None
    if not 1 <= provider_port <= 65535 or any(p in ('.','..') for p in urllib.parse.unquote(parsed.path).split('/')):
        raise ValueError('Invalid provider base path')
    loopback_host=text('PROVIDER_LOOPBACK_HOST','false',5)
    if loopback_host not in ('true','false') or loopback_host=='true' and parsed.hostname!='host.docker.internal':
        raise ValueError('Provider loopback Host override is only allowed for host.docker.internal')
    def integer(key,default,maximum):
        raw=text(key,str(default),10)
        if not raw.isascii() or not raw.isdigit() or not 1<=int(raw)<=maximum:
            raise ValueError('Invalid '+key)
        return int(raw)
    ui_port=integer('UI_PORT',8088,65535)
    listen_port=integer('LISTEN_PORT',8080,65535)
    context=integer('MODEL_CONTEXT_LIMIT',8192,1048576)
    output=integer('MODEL_OUTPUT_LIMIT',4096,1048576)
    if output>context:raise ValueError('Output limit exceeds context limit')
    return {'upstreamHost': host, 'upstreamPort': int(port),
        'provider': {'scheme':parsed.scheme,'host':parsed.hostname,'port':provider_port,'basePath':parsed.path.rstrip('/'),'loopbackHost':loopback_host=='true'},
        'uiPort':ui_port,'listenPort':listen_port,
        'allowedHosts':{f'{h}:{p}' for h in ('127.0.0.1','localhost','[::1]') for p in (ui_port,listen_port)}|{f'atomic-agent-api:{listen_port}'},
        'allowedOrigins':{f'http://{h}:{ui_port}' for h in ('127.0.0.1','localhost','[::1]')},
        'public': {
        'modelId': model, 'modelLabel': label, 'workspaceRoot': root,
        'contextLimit':context,'outputLimit':output,
        'executionBackend': backend, 'capabilities': {'files': True, 'execution': backend == 'docker', 'browser': browser == 'true'}}}
