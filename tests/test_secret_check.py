import importlib.util,pathlib,tempfile,unittest,zipfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
s=importlib.util.spec_from_file_location('release_secret_gate',ROOT/'tools/secret_check.py');gate=importlib.util.module_from_spec(s);s.loader.exec_module(gate)
class SecretTests(unittest.TestCase):
 def test_common_credentials_and_private_xml(self):
  samples=[('gh'+'p_'+'A'*36).encode(),('-----BEGIN '+'PRIVATE KEY-----').encode(),('<RSA'+'KeyValue><Modulus>public</Modulus><'+'D>private</D></RSAKeyValue>').encode()]
  for sample in samples:self.assertTrue(gate.inspect('source.py',sample))
 def test_no_secret_value_in_results(self):
  token=('gh'+'p_'+'Z'*36).encode();findings=gate.inspect('source.py',token)
  self.assertNotIn(token.decode(),str(findings));self.assertEqual(set(findings[0]),{'path','rule'})
 def test_runtime_state_excluded_and_public_key_allowed(self):
  self.assertTrue(gate.inspect('settings.json',b'{}'))
  self.assertTrue(gate.inspect('models/private.gguf',b'fixture'))
  self.assertFalse(gate.inspect('updates/trusted-key.xml',b'<RSAKeyValue><Modulus>public</Modulus><Exponent>AQAB</Exponent></RSAKeyValue>'))
 def test_archive_gate(self):
  with tempfile.TemporaryDirectory() as name:
   p=pathlib.Path(name)/'artifact.zip'
   with zipfile.ZipFile(p,'w') as z:z.writestr('browser.env','secret fixture')
   self.assertTrue(gate.scan_archive(p))
if __name__=='__main__':unittest.main()
