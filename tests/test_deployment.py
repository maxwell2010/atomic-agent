import argparse,importlib.util,json,pathlib,tempfile,unittest
from unittest.mock import patch
import sys
ROOT=pathlib.Path(__file__).resolve().parents[1];sys.path.insert(0,str(ROOT))
import deployment as d
class DeploymentTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.base=pathlib.Path(self.tmp.name)
        self.config={'project':'fixture-app','workspaceRoot':str(self.base/'projects'),'provider':'http://model-provider:8080/v1','modelId':'other-model','modelLabel':'Other model','uiPort':18198,'executionBackend':'disabled','browserEnabled':False,'release':'1.0.0'}
    def tearDown(self):self.tmp.cleanup()
    def test_core_disabled(self):
        c=d.render(self.config,self.base/'app',self.base/'data');self.assertEqual(set(c['services']),{'api','workspace'});self.assertEqual(c['services']['api']['ports'],['127.0.0.1:18198:8080']);self.assertTrue(c['networks']['workspace-net']['internal'])
    def test_optional_topology_bounded_isolated(self):
        self.config.update(executionBackend='docker',browserEnabled=True);c=d.render(self.config,self.base/'app',self.base/'data');self.assertEqual(len(c['services']),9)
        for runtime in ['python','node','go','rust','typescript']:
            s=c['services']['runner-'+runtime];self.assertTrue(s['volumes'][0]['read_only']);self.assertEqual(s['networks'],['runner-net']);self.assertEqual(s['mem_limit'],'768m');self.assertEqual(s['pids_limit'],128);self.assertNotIn('ports',s)
        self.assertNotIn('front',c['services']['browser']['networks']);self.assertNotIn('browser-front',c['services']['browser']['networks']);self.assertIn('browser-front',c['services']['browser-egress']['networks']);self.assertTrue(c['networks']['browser-net']['internal']);self.assertTrue(c['networks']['browser-egress-net']['internal'])
    def test_pinned_runtime_bases(self):
        self.assertTrue(all('@sha256:' in x and len(x.rsplit(':',1)[1])==64 for x in d.BASES.values()))
    def test_startup_lease_ephemeral_and_validated(self):
        before=dict(self.config);token='a'*48
        c=d.render(self.config,self.base/'app',self.base/'data',startup_lease=token);self.assertEqual(c['services']['api']['environment']['UPDATE_STARTUP_LEASE'],token);self.assertEqual(before,self.config)
        self.assertEqual(c['services']['api']['environment']['UPDATE_STARTUP_ACK'],'/update-control/'+__import__('hashlib').sha256(token.encode()).hexdigest()+'.json');self.assertTrue(c['services']['api']['volumes'][0]['read_only']);self.assertEqual(c['services']['api']['volumes'][0]['target'],'/update-control')
        self.assertNotIn('UPDATE_STARTUP_LEASE',d.render(self.config,self.base/'app',self.base/'data')['services']['api']['environment'])
        with self.assertRaises(ValueError):d.render(self.config,self.base/'app',self.base/'data',startup_lease='bad')
    def test_explicit_candidate_stop_uses_candidate_not_current_pointer(self):
        target=self.base/'installed';data=target/'data';data.mkdir(parents=True);candidate=target/'versions'/'2.0.0';candidate.mkdir(parents=True);(candidate/'VERSION').write_text('2.0.0');(target/'current.json').write_text(json.dumps({'version':'1.0.0','path':'versions/1.0.0'}));(data/'settings.json').write_text(json.dumps(self.config))
        cfg={**self.config,'release':'2.0.0'};(data/'compose-2.0.0.json').write_text(json.dumps(d.render(cfg,candidate,data,startup_lease='b'*48)))
        with patch.object(d,'command',return_value='') as command:d.lifecycle(target,'stop',app_root=candidate)
        self.assertIn(str(data/'compose-2.0.0.json'),command.call_args.args[0]);self.assertEqual(command.call_args.args[0][-1],'stop')
    def test_managed_cpu_model_never_publishes_or_writes_weights(self):
        self.config.update(managedModel=True,managedModelPath=str(self.base/'model.gguf'),providerLoopbackHost=True)
        c=d.render(self.config,self.base/'app',self.base/'data');model=c['services']['managed-model']
        self.assertNotIn('ports',model);self.assertEqual(model['networks'],['model-net']);self.assertTrue(c['networks']['model-net']['internal']);self.assertTrue(model['volumes'][0]['read_only']);self.assertEqual(model['mem_limit'],'2g');self.assertEqual(c['services']['api']['environment']['PROVIDER_LOOPBACK_HOST'],'false');self.assertEqual(c['services']['api']['environment']['PROVIDER_BASE_URL'],'http://managed-model:8080/v1')
    def test_secrets_not_in_public_environment(self):
        data=self.base/'data';data.mkdir();(data/'provider.key').write_text('FAKE_CREDENTIAL_FOR_TEST')
        self.config['providerKeyProvider']=self.config['provider']
        c=d.render(self.config,self.base/'app',data);self.assertNotIn('FAKE_CREDENTIAL_FOR_TEST',json.dumps(c));self.assertEqual(c['services']['api']['environment']['PROVIDER_API_KEY_FILE'],'/run/secrets/provider.key')
        self.config['provider']='https://different-provider.example/v1'
        self.assertNotIn('PROVIDER_API_KEY_FILE',d.render(self.config,self.base/'app',data)['services']['api']['environment'])
    def test_immutable_version_and_target_data(self):
        root=self.base/'package';(root/'src').mkdir(parents=True);(root/'src'/'x.py').write_text('safe');(root/'VERSION').write_text('1.0.0')
        import hashlib
        files=[{'path':'src/x.py','sha256':hashlib.sha256(b'safe').hexdigest()},{'path':'VERSION','sha256':hashlib.sha256(b'1.0.0').hexdigest()}];(root/'manifest.json').write_text(json.dumps({'files':files}))
        target=self.base/'install';args=argparse.Namespace(project='fixture-app',provider='http://model-provider/v1',model='local-model',execution_backend='disabled',browser_enabled=False)
        cfg=d.prepare(root,args,target,self.base/'projects');self.assertEqual(cfg['release'],'1.0.0');self.assertTrue((target/'versions'/'1.0.0'/'src'/'x.py').exists());self.assertTrue((target/'data'/'settings.json').exists())
        (target/'versions'/'1.0.0'/'src'/'x.py').write_text('tampered')
        with self.assertRaises(ValueError):d.prepare(root,args,target,self.base/'projects')
    def test_build_and_check_never_start_containers(self):
        # Pure topology generation has no process or network effects.
        with patch.object(d,'command',side_effect=AssertionError('unexpected process')):d.render(self.config,self.base/'app',self.base/'data')
if __name__=='__main__':unittest.main()
