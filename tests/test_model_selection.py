"""Model selection uses only a local fake provider; no real models or secrets."""
import http.client,http.server,json,pathlib,sys,threading,unittest
from unittest.mock import patch
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parents[1]/'src'))
from provider import Provider
from runtime_config import load_config

class Upstream(http.server.BaseHTTPRequestHandler):
    posts=[]
    def log_message(self,*args):pass
    def do_GET(self):
        if self.path=='/health':result={'status':'ok','loaded':True,'model':'alpha'}
        elif self.path=='/custom/v1/models':result={'secret':'fixture-provider-key','provider':'private-address','data':[{'id':'alpha','status':{'value':'loaded'},'secret':'fixture-provider-key'},{'id':'beta','status':{'value':'loading'}},{'id':'gamma'},{'id':'<script>bad</script>'}]}
        else:self.send_response(404);self.end_headers();return
        data=json.dumps(result).encode();self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
    def do_POST(self):
        data=json.loads(self.rfile.read(int(self.headers['Content-Length'])));self.posts.append((self.path,data,self.headers.get('Authorization')))
        raw=json.dumps({'model':data['model'],'choices':[{'message':{'role':'assistant','content':'fixture'}}]}).encode()
        self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(raw)));self.end_headers();self.wfile.write(raw)

class ModelSelection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Upstream);cls.thread=threading.Thread(target=cls.server.serve_forever,daemon=True);cls.thread.start()
    @classmethod
    def tearDownClass(cls):cls.server.shutdown();cls.server.server_close();cls.thread.join()
    def provider(self):return Provider(load_config({'PROVIDER_BASE_URL':'http://127.0.0.1:'+str(self.server.server_port)+'/custom/v1','MODEL_ID':'alpha'}),'fixture-provider-key')
    def test_sanitized_catalog(self):
        result=self.provider().models();self.assertEqual([m['id'] for m in result['data']],['alpha','beta','gamma']);self.assertNotIn('secret',json.dumps(result));self.assertNotIn('private-address',json.dumps(result))
    def test_selection_does_not_change_default(self):
        p=self.provider();self.assertEqual(p.validate_model('gamma'),'gamma');self.assertEqual(p.model,'alpha')
    def test_unknown_and_malformed_rejected(self):
        p=self.provider()
        for value in ('missing','../bad<script>',{},['alpha'],'','alpha\r\nX:1'):
            with self.subTest(value=value),self.assertRaises(ValueError):p.validate_model(value)
    def test_loading_is_model_specific(self):
        p=self.provider();status,result=p.health('beta');self.assertEqual(status,503);self.assertFalse(result['loaded']);self.assertEqual(result['model'],'beta')
        status,result=p.health('gamma');self.assertEqual(status,200);self.assertEqual(result['model'],'gamma')
    def test_catalog_cache_does_not_expose_mutable_state(self):
        p=self.provider();p.models()['data'].clear();self.assertEqual(len(p.models()['data']),3)
    def test_initial_loading_without_catalog_does_not_grant_generation(self):
        from provider import ProviderError
        p=self.provider()
        class Loading:
            status=503
        class Connection:
            def close(self):pass
        with patch.object(p,'models',side_effect=ProviderError('not ready')),patch.object(p,'open',return_value=(Connection(),Loading())):
            status,data=p.health();self.assertEqual(status,503);self.assertEqual(data['status'],'loading')
            with self.assertRaises(ProviderError):p.validate_model('alpha')
    def test_gateway_enforces_list_and_health_without_credentials(self):
        import proxy_v2
        p=self.provider();before=len(Upstream.posts)
        with patch.object(proxy_v2,'PROVIDER',p):
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),proxy_v2.Proxy);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def request(method,path,body=None):
                conn=http.client.HTTPConnection('127.0.0.1',server.server_port,timeout=4);conn.request(method,path,json.dumps(body) if body is not None else None,{'Host':'127.0.0.1:8088','Content-Type':'application/json'});r=conn.getresponse();data=r.read();status=r.status;headers=dict(r.getheaders());conn.close();return status,data,headers
            try:
                status,data,_=request('GET','/v1/models');self.assertEqual(status,200);self.assertNotIn(b'fixture-provider-key',data);self.assertNotIn(b'private-address',data)
                status,data,_=request('GET','/health?model=beta');self.assertEqual(status,503);self.assertEqual(json.loads(data)['model'],'beta')
                self.assertEqual(request('GET','/health?model=missing')[0],400);self.assertEqual(request('GET','/health?model=alpha&model=gamma')[0],400)
                body={'model':'missing','messages':[{'role':'user','content':'fixture'}],'max_tokens':8}
                self.assertEqual(request('POST','/v1/chat/completions',body)[0],400);self.assertEqual(len(Upstream.posts),before)
                body['model']='gamma';status,data,headers=request('POST','/v1/chat/completions',body);self.assertEqual(status,200);self.assertEqual(Upstream.posts[-1][0],'/custom/v1/chat/completions');self.assertEqual(Upstream.posts[-1][1]['model'],'gamma');self.assertEqual(Upstream.posts[-1][2],'Bearer fixture-provider-key');self.assertNotIn('Authorization',headers)
            finally:server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
