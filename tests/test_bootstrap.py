import hashlib,io,json,pathlib,sys,tempfile,unittest
from unittest.mock import patch
ROOT=pathlib.Path(__file__).resolve().parents[1];sys.path.insert(0,str(ROOT));import bootstrap as b
class Response(io.BytesIO):
    status=200;headers={}
    def __enter__(self):return self
    def __exit__(self,*args):self.close()
class BootstrapTests(unittest.TestCase):
    def test_known_local_ports_only_and_no_recursive_ui(self):
        with patch.object(b,'free_port',side_effect=[8088,8089]),patch.object(b,'probe',side_effect=lambda p:'local-model' if p==8088 else None) as probe,patch.object(b.deployment,'find_docker',return_value='docker'),patch.object(b.deployment,'command',return_value='linux'):
            result=b.discover()
        self.assertEqual(result['defaults']['uiPort'],8089);self.assertEqual(result['provider']['baseUrl'],'http://host.docker.internal:8088/v1');self.assertTrue(result['provider']['providerLoopbackHost']);self.assertEqual([x.args[0] for x in probe.call_args_list],[8088]);self.assertFalse(result['downloads'])
    def test_no_model_is_not_faked(self):
        with patch.object(b,'free_port',return_value=8090),patch.object(b,'probe',return_value=None) as probe,patch.object(b.deployment,'find_docker',return_value='docker'),patch.object(b.deployment,'command',return_value='linux'):
            result=b.discover()
        self.assertEqual(result['state'],'model-selection-required');self.assertIsNone(result['provider']);self.assertEqual([x.args[0] for x in probe.call_args_list],list(b.KNOWN_PORTS))
    def test_existing_docker_never_installs(self):
        with patch.object(b.deployment,'find_docker',return_value='docker'),patch.object(b.deployment,'command',return_value='linux'),patch.object(b.subprocess,'Popen',side_effect=AssertionError('unexpected install')):self.assertFalse(b.ensure_docker()['installation_started'])
    def test_probe_invalid_and_oversized(self):
        with patch.object(b.urllib.request,'urlopen',return_value=Response(b'{"data":[{"id":"bad model"}]}')):self.assertIsNone(b.probe(8088))
        with patch.object(b.urllib.request,'urlopen',return_value=Response(b'x'*131073)):self.assertIsNone(b.probe(8088))
    def test_hash_failure_never_activates(self):
        with tempfile.TemporaryDirectory() as tmp:
            target=pathlib.Path(tmp)/'model.gguf';meta={'url':'https://huggingface.co/Qwen/fixture','sha256':'0'*64,'bytes':3}
            with patch.object(b.urllib.request,'urlopen',return_value=Response(b'bad')),self.assertRaises(ValueError):b.download_verified(meta,target)
            self.assertFalse(target.exists())
    def test_verified_synthetic_download(self):
        with tempfile.TemporaryDirectory() as tmp:
            target=pathlib.Path(tmp)/'model.gguf';meta={'url':'https://huggingface.co/Qwen/fixture','sha256':hashlib.sha256(b'yes').hexdigest(),'bytes':3}
            with patch.object(b.urllib.request,'urlopen',return_value=Response(b'yes')):r=b.download_verified(meta,target)
            self.assertTrue(r['verified']);self.assertEqual(target.read_bytes(),b'yes')
    def test_unapproved_origin_rejected_offline(self):
        with tempfile.TemporaryDirectory() as tmp,patch.object(b.urllib.request,'urlopen',side_effect=AssertionError('network')):
            with self.assertRaises(ValueError):b.download_verified({'url':'https://unapproved.example/file','sha256':'0'*64,'bytes':3},pathlib.Path(tmp)/'x')
    def test_verified_cache_reused_without_network(self):
        with tempfile.TemporaryDirectory() as tmp:
            target=pathlib.Path(tmp)/'model.gguf';target.write_bytes(b'yes');meta={'url':'https://huggingface.co/Qwen/fixture','sha256':hashlib.sha256(b'yes').hexdigest(),'bytes':3}
            with patch.object(b.urllib.request,'urlopen',side_effect=AssertionError('unexpected network')):self.assertTrue(b.download_verified(meta,target)['reused'])
    def test_complete_partial_verified_before_resume_request(self):
        with tempfile.TemporaryDirectory() as tmp:
            target=pathlib.Path(tmp)/'model.gguf';target.with_suffix('.gguf.part').write_bytes(b'yes');meta={'url':'https://huggingface.co/Qwen/fixture','sha256':hashlib.sha256(b'yes').hexdigest(),'bytes':3}
            with patch.object(b.urllib.request,'urlopen',side_effect=AssertionError('unexpected network')):self.assertTrue(b.download_verified(meta,target)['resumed'])
    def test_catalog_pins_complete(self):
        c=b.catalog()
        for key in ('smallCpuModel','windowsCpuRuntime','linuxCpuRuntime'):
            self.assertEqual(len(c[key]['sha256']),64);self.assertGreater(c[key]['bytes'],0);self.assertNotIn(' ',c[key]['url']);self.assertTrue(c[key]['licenseUrl'].startswith('https://'))
if __name__=='__main__':unittest.main()
