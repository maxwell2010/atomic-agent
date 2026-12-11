"""Synthetic export/installer regression tests. No real credentials or deployments accessed."""
import argparse,hashlib,importlib.util,json,pathlib,re,tempfile,unittest,zipfile
from unittest.mock import patch
ROOT=pathlib.Path(__file__).resolve().parents[1]
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module);return module
BUILDER=ROOT/'build_bundle.py' if (ROOT/'build_bundle.py').exists() else ROOT/'tools'/'build_bundle.py'
b=load('bundle_under_test',BUILDER)
class DistributionTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='atomic-dist-regression-');self.base=pathlib.Path(self.tmp.name)
        self.source=self.base/'source';self.source.mkdir()
        for name in b.FILES+['static/'+n for n in b.STATIC]:
            path=self.source/name;path.parent.mkdir(parents=True,exist_ok=True);path.write_text('safe fixture\n')
    def tearDown(self):self.tmp.cleanup()
    def export(self):
        out=self.base/'export';b.build(self.source,out);return out
    def arguments(self,**changes):
        args=argparse.Namespace(project='atomic-test',workspace=str(self.base/'projects'),install_dir=str(self.base/'installation'),provider='http://model-provider:8080/v1',model='local-model',execution_backend='disabled',mode='check')
        for key,value in changes.items():setattr(args,key,value)
        return args
    def test_secret_history_projects_models_excluded(self):
        canary='EXCLUDED_'+'PRIVATE_'+'CANARY_'+'483729'
        for name in ('browser.env','state/server.log','projects/private.txt','profiles/chat.json','models/private.gguf','assets/avatar.png'):
            path=self.source/name;path.parent.mkdir(parents=True,exist_ok=True);path.write_text(canary)
        out=self.export()
        with zipfile.ZipFile(out.with_suffix('.zip')) as z:
            self.assertFalse(any(canary.encode() in z.read(n) for n in z.namelist()))
        self.assertTrue((out/'tests'/'test_distribution.py').is_file());self.assertTrue((out/'tools'/'build_bundle.py').is_file())
    def test_manifest_all_hashes(self):
        out=self.export();m=json.loads((out/'manifest.json').read_text())
        for name in re.findall(r'^mod (\w+);', (out/'native/src/main.rs').read_text(encoding='utf-8'), re.M):
            self.assertTrue((out/'native/src'/f'{name}.rs').is_file(), f'Missing exported native module: {name}')
        for f in m['files']:self.assertEqual(hashlib.sha256((out/f['path']).read_bytes()).hexdigest(),f['sha256'])
    def test_public_font_remains_byte_exact(self):
        out=self.export()
        for name,(size,digest) in b.NATIVE_BINARY.items():
            data=(out/name).read_bytes()
            self.assertEqual(len(data),size);self.assertEqual(hashlib.sha256(data).hexdigest(),digest)
            self.assertEqual(data,(b.META/name).read_bytes())
    def test_changed_binary_font_rejected_before_export(self):
        original=pathlib.Path.read_bytes
        def altered(path):
            data=original(path)
            if any(path==b.META/name for name in b.NATIVE_BINARY):return data[:-1]+bytes([data[-1]^1])
            return data
        with patch.object(pathlib.Path,'read_bytes',altered),self.assertRaisesRegex(ValueError,'font integrity'):
            self.export()
        self.assertFalse((self.base/'export').exists())
    def test_private_source_rejected_before_export(self):
        # Construct a synthetic private path without embedding a personal path in test source.
        (self.source/'proxy_v2.py').write_text('private='+chr(67)+':'+chr(92)+'Users'+chr(92)+'SyntheticOwner')
        with self.assertRaises(ValueError):self.export()
        self.assertFalse((self.base/'export').exists())
    def test_tamper_rejected(self):
        out=self.export();d=load('deploy_tampered',out/'deploy.py');(out/'src'/'proxy_v2.py').write_text('tampered')
        with self.assertRaises(ValueError):d.verify_manifest()
    def test_extra_source_rejected(self):
        out=self.export();d=load('deploy_extra',out/'deploy.py');(out/'src'/'extra-secret.py').write_text('unlisted')
        with self.assertRaises(ValueError):d.verify_manifest()
    def test_manifest_traversal_rejected(self):
        out=self.export();d=load('deploy_paths',out/'deploy.py');m=json.loads((out/'manifest.json').read_text());m['files'].append({'path':'../outside','sha256':'0'*64});(out/'manifest.json').write_text(json.dumps(m))
        with self.assertRaises(ValueError):d.verify_manifest()
    def test_invalid_parameters(self):
        d=load('deploy_validation',ROOT/'deploy.py')
        cases=[dict(project='BAD NAME'),dict(workspace='relative'),dict(provider='ftp://model.example/v1'),dict(provider='http://user:password@model.example/v1'),dict(provider='http://model.example/v1?secret=x'),dict(provider='http://localhost:1234/v1'),dict(model='bad model'),dict(workspace=str(self.base/'installation'/'nested')),dict(workspace=str(pathlib.Path(self.base.anchor)))]
        for changes in cases:
            with self.subTest(changes=changes),self.assertRaises(ValueError):d.validate(self.arguments(**changes))
    def test_check_does_not_create_target(self):
        out=self.export();d=load('deploy_dryrun',out/'deploy.py');args=self.arguments()
        with patch.object(d.deployment,'find_docker',return_value=None):r=d.prepare(args)
        self.assertFalse(r['containers_started']);self.assertFalse(r['software_installed']);self.assertFalse(r['downloads']);self.assertFalse(pathlib.Path(args.install_dir).exists());self.assertFalse(pathlib.Path(args.workspace).exists())
    def test_unresponsive_docker_is_not_ready(self):
        out=self.export();d=load('deploy_timeout',out/'deploy.py');args=self.arguments()
        with patch.object(d.deployment,'find_docker',return_value='docker-fixture'),patch.object(d.subprocess,'run',side_effect=d.subprocess.TimeoutExpired('docker-fixture',10)):r=d.prepare(args)
        self.assertFalse(r['prerequisites_ready']);self.assertIsNone(r['compose']);self.assertIsNone(r['docker_engine']);self.assertFalse(pathlib.Path(args.install_dir).exists())
if __name__=='__main__':unittest.main()
