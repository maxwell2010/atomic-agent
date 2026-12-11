"""Allowlist-only source export. Never copies runtime state, images, model weights or secrets."""
import argparse,hashlib,json,pathlib,re,zipfile,os
HERE=pathlib.Path(__file__).resolve().parent
META=HERE if (HERE/'deploy.py').is_file() else HERE.parent
FILES=['.dockerignore','proxy_v2.py','security_guard.py','workspace_server.py','public_page.py','runner_service.py','browser_service.py','browser_proxy.py','browser-seccomp-derived.json','Dockerfile','browserDockerfile','browserDockerfile.dockerignore','browserEgressDockerfile','browserEgressDockerfile.dockerignore','runner-images/Dockerfile.runner','runner-images/Dockerfile.runner.dockerignore','runner-images/Dockerfile.typescript','runner-images/typescript-run.js','runner-images/typescript-test.js','runtime_config.py','provider.py','maintenance.py','PROVIDERS.md','managed-model/Dockerfile']
STATIC=['index.html','chat.css','manage.css','desktop.css','desktop.js','backup.js','model-picker.js','icons/chat.svg','icons/folder.svg','icons/tools.svg','icons/settings.svg','chat.js','agent.js','runner.js','browser.js','manage.js','easy.js','preferences.js','web.js','markdown.js','project-create.js','runtime-config.js']
OPTIONAL=[]
# Fixed native source names only: never recurse into Cargo build output or local state.
NATIVE_FILES=['native/Cargo.toml','native/Dockerfile.build','native/build.rs','native/src/icon.rs','native/src/main.rs','native/src/types.rs','native/src/task.rs','native/src/state.rs','native/src/streaming.rs','native/src/workspace.rs','native/src/api.rs','native/src/app.rs','native/src/updater.rs','native/src/services.rs','native/src/local_runtime.rs','native/src/boundary.rs','native/src/file_links.rs','native/src/explorer.rs','native/src/file_diff.rs','native/src/gguf.rs','native/src/gguf_runtime.rs','native/src/gguf_setup.rs','native/src/gguf_panel.rs','native/src/model_picker.rs','native/src/ui_theme.rs','native/src/markdown_layout_tests.rs','native/vendor/egui_commonmark/Cargo.toml','native/vendor/egui_commonmark/LICENSE-APACHE','native/vendor/egui_commonmark/LICENSE-MIT','native/vendor/egui_commonmark/PATCH-NOTES.md','native/vendor/egui_commonmark/README.md','native/vendor/egui_commonmark/src/lib.rs','native/vendor/egui_commonmark/src/parsers/mod.rs','native/vendor/egui_commonmark/src/parsers/pulldown.rs','native/assets/phosphor/LICENSE','native/assets/phosphor/NOTICE.md']
# Exact public asset bytes only; other binary files remain excluded.
NATIVE_BINARY={'native/assets/phosphor/Phosphor.ttf':(488636,'06b91e022b7ee899a63efced879392a74f0bacbda54e4467e9f663220d173a10')}
BLOCKED_SUFFIXES={'.env','.gguf','.safetensors','.bin','.exe','.dll','.log','.png','.jpg','.jpeg','.ico','.zip','.sqlite','.db'}
def sha(b):return hashlib.sha256(b).hexdigest()
def clean(text):
    text=re.sub(r'D:(?:[/\\]+)Atomic','Workspace',text)
    text=text.replace('D Atomic','Workspace')
    for key,value in [('MODEL_ID','local-model'),('MODEL_LABEL','Local Model'),('UPSTREAM_HOST','model-provider'),('WORKSPACE_ROOT','/workspace'),('EXECUTION_BACKEND','disabled'),('BROWSER_ENABLED','false')]:
        text=re.sub(r"(text\('"+key+r"', )'[^']*'",lambda m:m.group(1)+repr(value),text)
    # Original custom avatar/icon is deliberately omitted.
    text=text.replace('href="/icon.png"','href="data:,"')
    text=text.replace("'/icon.png': ('icon.png', 'image/png'), ", '')
    text=text.replace('strata-atomic-qwen4-api:8080','atomic-agent-api:8080')
    text=text.replace("text('WORKSPACE_ROOT', 'Workspace'", "text('WORKSPACE_ROOT', '/workspace'")
    text=text.replace("text('EXECUTION_BACKEND', 'docker'", "text('EXECUTION_BACKEND', 'disabled'")
    text=text.replace("text('BROWSER_ENABLED', 'true'", "text('BROWSER_ENABLED', 'false'")
    return text
def check_private(name,data):
    if pathlib.Path(name).suffix.lower() in BLOCKED_SUFFIXES:raise ValueError('Forbidden artifact: '+name)
    text=data.decode('utf-8')
    if re.search(r'(?i)(?<![a-z0-9])[a-z]:[\\/]|/Users/[a-z0-9_-]+|/home/(?!pwuser(?:/|$))[a-z0-9_-]+|Users[\\/][a-z0-9_-]+',text):raise ValueError('Personal absolute path in '+name)
    if re.search(r'(?im)^\s*(BROWSER_PROXY_TOKEN|API_KEY|PASSWORD|ACCESS_TOKEN)\s*=\s*[A-Za-z0-9_\-]{20,}',text):raise ValueError('Possible secret assignment in '+name)
def build(source,out):
    source=source.resolve(strict=True);out=out.absolute()
    if out.exists():raise ValueError('Export destination must not exist; choose a fresh directory')
    payload={}
    for relative in FILES+['static/'+x for x in STATIC]+[x for x in OPTIONAL if (source/x).exists()]:
        path=source/relative
        if not path.is_file() or path.is_symlink():raise ValueError('Required regular source missing: '+relative)
        text=clean(path.read_text(encoding='utf-8-sig'))
        if relative=='static/index.html':
            app_version=(META/'VERSION').read_text(encoding='utf-8').strip()
            text=re.sub(r'(<meta name="application-version" content=")[^"]*',lambda m:m.group(1)+app_version,text)
        # Compiled service images must be rebuilt from this sanitized source.
        if relative=='Dockerfile':text=text.replace('COPY static /app/static','COPY static /app/static')
        payload['src/'+relative]=text.encode()
    for relative in ['.gitattributes','.gitignore','VERSION','deploy.py','deployment.py','updater.py','install.ps1','start.cmd','README.md','ARCHITECTURE.md','PRIVACY.md','THIRD-PARTY-NOTICES.md','updates/crypto.ps1','updates/trusted-key.xml','tools/secret_check.py','tools/check_native_pe.py','tools/first_run_test.py','tools/launcher/AtomicAgentLauncher.cs','tools/launcher/build.ps1','tools/launcher/README.md']:
        payload[relative]=(META/relative).read_bytes()
    for relative in ['bootstrap.py','bootstrap-catalog.json','UPDATES.md','RELEASE-NOTES.md','tools/pack_release.py','tools/build_verifier.py','updates/SignatureVerifier.cs']:
        if (META/relative).is_file():payload[relative]=(META/relative).read_bytes()
    payload['tools/build_bundle.py']=pathlib.Path(__file__).read_bytes()
    for relative in NATIVE_FILES+list(NATIVE_BINARY)+['native/Cargo.lock']:
        path=META/relative
        if relative=='native/Cargo.lock' and not path.exists():continue
        if not path.is_file() or path.is_symlink():raise ValueError('Required regular native source missing: '+relative)
        payload[relative]=path.read_bytes()
    for path in (META/'licenses').glob('*.txt'):payload['licenses/'+path.name]=path.read_bytes()
    for path in (META/'tests').glob('test_*.py'):payload['tests/'+path.name]=path.read_bytes()
    for name in ['markdown-security-test.cjs','runtime_config_test.py','provider_test.py','maintenance_test.py','browser_preview_test.py','runtime_limits_test.js']:
        test=source/'test-results'/name
        if not test.exists():test=source/'tests'/name
        if test.is_file():payload['src/tests/'+name]=clean(test.read_text(encoding='utf-8-sig')).encode('utf-8')
    for name,data in payload.items():
        if name in NATIVE_BINARY:
            expected_size,expected_sha=NATIVE_BINARY[name]
            if len(data)!=expected_size or sha(data)!=expected_sha or data[:4]!=b'\x00\x01\x00\x00':raise ValueError('Public font integrity mismatch: '+name)
            continue
        data=data.decode('utf-8-sig').replace('\r\n','\n').replace('\r','\n').encode('utf-8')
        payload[name]=data
        check_private(name,data)
    manifest={'format':1,'kind':'source-only foundation; not a complete offline installer','privacy':{'allowlist_only':True,'excluded':['runtime env/secrets','chat histories','projects','logs/reports/screenshots','custom avatars/icons','models/tokenizers/packs','container images/volumes','compiled Windows launcher']},'files':[{'path':name,'sha256':sha(data),'bytes':len(data)} for name,data in sorted(payload.items())]}
    payload['manifest.json']=json.dumps(manifest,indent=2).encode()
    archive=out.with_suffix('.zip')
    if archive.exists():raise ValueError('Archive already exists')
    # All checks finish before writing the export tree.
    out.mkdir(parents=True)
    for name,data in payload.items():p=out/name;p.parent.mkdir(parents=True,exist_ok=True);p.write_bytes(data)
    with zipfile.ZipFile(archive,'x',zipfile.ZIP_DEFLATED) as z:
        for name,data in sorted(payload.items()):z.writestr(name,data)
    return {'export':str(out),'archive':str(archive),'files':len(payload),'archive_sha256':sha(archive.read_bytes()),'privacy_checks':'passed','contains_models':False,'contains_runtime_secrets':False}
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--source',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args()
    print(json.dumps(build(a.source,a.out),indent=2))
