"""Strict input checks for the reviewed Qwen4 protocol gaps. Never transforms input."""
import json
import math
import re

MAX_BYTES = 8 * 1024 * 1024
MAX_DEPTH = 48
MAX_NODES = 100000
RESERVED = re.compile('[\U000F0E00-\U000F0EFF]')

class GuardError(ValueError):
    """Only fixed, non-input-derived messages may be returned to callers."""

def _budget(text, budget):
    depth = 0
    quoted = escaped = primitive = False
    for ch in text:
        if quoted:
            if escaped:
                escaped = False
            elif ch == '\\':
                escaped = True
            elif ch == '"':
                quoted = False
            continue
        if ch in ' \t\r\n,:':
            primitive = False
            continue
        if ch in '}]':
            depth -= 1
            primitive = False
            continue
        if ch in '{[':
            depth += 1
            if depth > MAX_DEPTH:
                raise GuardError('JSON nesting limit exceeded')
            budget[0] += 1
            primitive = False
        elif ch == '"':
            quoted = True
            primitive = False
            budget[0] += 1
        elif not primitive:
            budget[0] += 1
            primitive = True
        if budget[0] > MAX_NODES:
            raise GuardError('JSON node limit exceeded')

def _pairs(pairs):
    out = {}
    for key, value in pairs:
        if key in out:
            raise GuardError('Duplicate JSON object key')
        out[key] = value
    return out

def _constant(_):
    raise GuardError('Non-finite JSON number is not accepted')

def _parse(text, budget):
    _budget(text, budget)
    try:
        return json.loads(text, object_pairs_hook=_pairs, parse_constant=_constant)
    except GuardError:
        raise
    except (ValueError, RecursionError, OverflowError):
        raise GuardError('Malformed JSON') from None

def _text_content(content):
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for item in content:
            if isinstance(item, str):
                parts.append(item)
            elif isinstance(item, dict) and item.get('type') in (None, 'text', 'input_text', 'output_text', 'summary_text', 'reasoning_text'):
                if isinstance(item.get('text'), str):
                    parts.append(item['text'])
            elif isinstance(item, dict) and item.get('type') == 'refusal':
                if isinstance(item.get('refusal'), str):
                    parts.append(item['refusal'])
        return ''.join(parts)
    return ''

def _wrapper(text):
    body = text.strip()
    if body.startswith('<tool_response>') and body.endswith('</tool_response>'):
        raise GuardError('Whole user tool-response wrapper is not accepted')

def _walk(value, budget, depth=0, context=''):
    if depth > MAX_DEPTH:
        raise GuardError('JSON nesting limit exceeded')
    if isinstance(value, float) and not math.isfinite(value):
        raise GuardError('Non-finite JSON number is not accepted')
    if isinstance(value, str):
        if RESERVED.search(value):
            raise GuardError('Reserved tokenizer sentinel character is not accepted')
        # Reject unpaired UTF-16 surrogates, which fail UTF-8 prompt encoding downstream.
        if any(0xD800 <= ord(c) <= 0xDFFF for c in value):
            raise GuardError('Invalid Unicode scalar value')
    elif isinstance(value, list):
        for item in value:
            _walk(item, budget, depth+1, context)
    elif isinstance(value, dict):
        identifier_context = context in ('function', 'tools', 'functions', 'tool_choice') or value.get('type') in (
            'function', 'tool', 'tool_use', 'function_call', 'custom_tool_call', 'multi_agent_call')
        if identifier_context:
            for field in ('name', 'namespace', 'action'):
                ident = value.get(field)
                if isinstance(ident, str) and ('<' in ident or '>' in ident):
                    raise GuardError('Angle bracket in tool or function identifier is not accepted')
        if value.get('role') == 'user':
            _wrapper(_text_content(value.get('content')))
        # Responses compaction triggers can also become user text without a role field.
        if value.get('type') == 'compaction_trigger':
            content = value.get('content')
            _wrapper(_text_content(content) if content not in (None, '', []) else
                     _text_content(value.get('prompt') or value.get('text')))
        for key, item in value.items():
            _walk(key, budget, depth+1)
            # A partial marker can become complete when the template appends its own >.
            if '<' in key or '>' in key:
                raise GuardError('Angle bracket in JSON object key is not accepted')
            _walk(item, budget, depth+1, key)
            # Strata materializes historical function argument JSON before rendering.
            argument_field = key == 'arguments' or (key == 'input' and value.get('type') == 'tool_use')
            if argument_field and isinstance(item, str) and item.lstrip().startswith(('{', '[')):
                _walk(_parse(item, budget), budget, depth+1)

def validate_json(body, path):
    if len(body) > MAX_BYTES:
        raise GuardError('Request body limit exceeded')
    try:
        text = body.decode('utf-8', errors='strict')
    except UnicodeError:
        raise GuardError('Request body must be UTF-8 JSON') from None
    budget = [0]
    value = _parse(text, budget)
    if not isinstance(value, dict):
        raise GuardError('Request body must be a JSON object')
    _walk(value, budget)
    if path == '/v1/responses' and isinstance(value.get('input'), str):
        _wrapper(value['input'])
    return value

def validate_headers(headers):
    for key in ('Host', 'Origin', 'Content-Length', 'Transfer-Encoding'):
        if len(headers.get_all(key, [])) > 1:
            raise GuardError('Duplicate HTTP framing or origin header')
    if headers.get('Transfer-Encoding') is not None:
        raise GuardError('Transfer-Encoding is not accepted')
