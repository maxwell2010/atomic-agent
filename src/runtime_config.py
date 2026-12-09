"""Validated deployment settings. Public projection never includes upstream details."""
import ipaddress
import os
import re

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
    return {'upstreamHost': host, 'upstreamPort': int(port), 'public': {
        'modelId': model, 'modelLabel': label, 'workspaceRoot': root,
        'executionBackend': backend, 'capabilities': {'files': True, 'execution': backend == 'docker', 'browser': browser == 'true'}}}
