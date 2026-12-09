"""Offline provider and gateway tests using local metadata/SSE stubs, never a model."""
import http.client
import http.server
import io
import json
import pathlib
import ssl
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch,MagicMock

sys.path.insert(0,str(pathlib.Path(__file__).resolve().parents[1]))
from runtime_config import load_config
from provider import Provider,ProviderError,load_api_key

class Stub(http.server.BaseHTTPRequestHandler):
    calls=[]
    def log_message(self,*args):pass
    def do_GET(self):
        self.calls.append((self.path,self.headers.get('Authorization')))
        if self.path=='/health':self.send_response(404);self.end_headers();return
        data=json.dumps({'data':[{'id':'test-model'}]}).encode()
        self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
    def do_POST(self):
        self.rfile.read(int(self.headers.get('Content-Length','0')))
        self.calls.append((self.path,self.headers.get('Authorization')))
        if self.path.endswith('/responses'):
            self.send_response(429);self.end_headers();self.wfile.write(b'private-secret');return
        if self.path.endswith('/messages'):
            self.send_response(302);self.send_header('Location','https://unrelated.invalid/');self.end_headers();return
        self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Transfer-Encoding','chunked');self.end_headers()
        for part in (b'data: {"content":"ok"}\n\n',b'data: [DONE]\n\n'):
            self.wfile.write(('%x\r\n'%len(part)).encode()+part+b'\r\n');self.wfile.flush()
        self.wfile.write(b'0\r\n\r\n')

class ProviderTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Stub)
        cls.thread=threading.Thread(target=cls.server.serve_forever,daemon=True);cls.thread.start()
    @classmethod
    def tearDownClass(cls):cls.server.shutdown();cls.server.server_close();cls.thread.join()
    def settings(self):return load_config({'PROVIDER_BASE_URL':f'http://127.0.0.1:{self.server.server_port}/custom/v1','MODEL_ID':'test-model'})
    def test_metadata_fallback_and_sse(self):
        provider=Provider(self.settings(),'private-secret')
        status,data=provider.health();self.assertEqual(status,200);self.assertTrue(data['loaded'])
        conn,response=provider.open('POST','/v1/chat/completions',b'{}')
        try:self.assertEqual(b''.join(provider.chunks(response)),b'data: {"content":"ok"}\n\ndata: [DONE]\n\n')
        finally:conn.close()
        self.assertIn(('/custom/v1/models','Bearer private-secret'),Stub.calls)
        self.assertIn(('/custom/v1/chat/completions','Bearer private-secret'),Stub.calls)
    def test_redirect_denied_and_status_preserved(self):
        provider=Provider(self.settings())
        with self.assertRaises(ProviderError):provider.open('POST','/v1/messages',b'{}')
        conn,response=provider.open('POST','/v1/responses',b'{}')
        try:self.assertEqual(response.status,429)
        finally:conn.close()
    def test_tls_uses_verifying_context(self):
        cfg=load_config({'PROVIDER_BASE_URL':'https://example.invalid/custom/v1'})
        context=ssl.create_default_context()
        self.assertTrue(context.check_hostname);self.assertEqual(context.verify_mode,ssl.CERT_REQUIRED)
        with patch('provider.ssl.create_default_context',return_value=context),patch('provider.http.client.HTTPSConnection') as connection:
            response=connection.return_value.getresponse.return_value;response.status=200
            Provider(cfg,'secret').open('GET','/v1/models')
            self.assertIs(connection.call_args.kwargs['context'],context)
            self.assertEqual(connection.return_value.request.call_args.args[1],'/custom/v1/models')
    def test_loopback_host_override_is_narrow(self):
        config=load_config({'PROVIDER_BASE_URL':'http://host.docker.internal:8088/v1','PROVIDER_LOOPBACK_HOST':'true'})
        with patch('provider.http.client.HTTPConnection') as conn:
            conn.return_value.getresponse.return_value.status=200
            Provider(config).open('GET','/v1/models')
            self.assertEqual(conn.call_args.args[:2],('host.docker.internal',8088))
            self.assertEqual(conn.return_value.request.call_args.kwargs['headers']['Host'],'127.0.0.1:8088')
            self.assertNotIn('Authorization',conn.return_value.request.call_args.kwargs['headers'])
        with self.assertRaises(ValueError):
            load_config({'PROVIDER_BASE_URL':'https://external.invalid/v1','PROVIDER_LOOPBACK_HOST':'true'})
        config['provider']['host']='external.invalid'
        with self.assertRaises(ProviderError):Provider(config).open('GET','/v1/models')
    def test_secret_file_and_projection(self):
        with tempfile.TemporaryDirectory() as folder:
            file=pathlib.Path(folder)/'provider-key';file.write_text('private-secret\n')
            self.assertEqual(load_api_key({'PROVIDER_API_KEY_FILE':str(file),'PROVIDER_API_KEY':'other'}),'private-secret')
        with self.assertRaises(ValueError):load_api_key({'PROVIDER_API_KEY':'bad\nheader'})
        public=load_config({'PROVIDER_API_KEY':'private-secret'})['public']
        self.assertNotIn('private-secret',json.dumps(public));self.assertNotIn('provider',public)
        with self.assertRaises(ValueError):Provider(load_config({'PROVIDER_BASE_URL':'http://example.invalid/v1'}),'secret')
    def test_stream_redaction_and_limit(self):
        provider=Provider(self.settings(),'private-secret')
        response=MagicMock();response.read1.side_effect=[b'data: private-',b'secret\n\n',b'']
        self.assertEqual(b''.join(provider.chunks(response)),b'data: [REDACTED]\n\n')
        response=MagicMock();response.read1.side_effect=[b'12345',b'']
        with self.assertRaises(ProviderError):b''.join(provider.chunks(response,4))
    def test_url_validation(self):
        for url in ('https://user:secret@example.invalid/v1','https://example.invalid/v1?key=x','https://example.invalid/%2e%2e/v1','file:///x','https://example.invalid:99999/v1','http://localhost:0/v1'):
            with self.subTest(url=url),self.assertRaises(ValueError):load_config({'PROVIDER_BASE_URL':url})

    def test_gateway_contract_no_auth_leak_and_exact_origin(self):
        import proxy_v2
        config=self.settings();config['public']['outputLimit']=64
        with patch.object(proxy_v2,'PROVIDER',Provider(config,'private-secret')),patch.object(proxy_v2,'RUNTIME_CONFIG',config):
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),proxy_v2.Proxy)
            thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def request(method,path,body=None,origin=None):
                client=http.client.HTTPConnection('127.0.0.1',server.server_port,timeout=3)
                headers={'Host':'127.0.0.1:8088','Content-Type':'application/json'}
                if origin:headers['Origin']=origin
                client.request(method,path,body,headers);response=client.getresponse();data=response.read();status=response.status;headers=dict(response.getheaders());client.close();return status,data,headers
            try:
                self.assertEqual(request('GET','/health')[0],200)
                status,data,_=request('GET','/client-config');self.assertEqual(status,200)
                self.assertNotIn(b'private-secret',data);self.assertNotIn(b'upstream',data)
                self.assertEqual(request('GET','/client-config',origin='http://localhost:9000')[0],403)
                self.assertEqual(request('GET','/client-config',origin='http://localhost:8088.evil.invalid')[0],403)
                body=json.dumps({'model':'test-model','messages':[{'role':'user','content':'fixture'}],'max_tokens':8,'stream':True})
                status,data,headers=request('POST','/v1/chat/completions',body)
                self.assertEqual(status,200);self.assertIn(b'data: [DONE]',data)
                self.assertNotIn('Authorization',headers);self.assertNotIn(b'private-secret',data)
                self.assertEqual(request('POST','/v1/chat/completions',body.replace('"max_tokens": 8','"max_tokens": 65'))[0],400)
                self.assertEqual(request('POST','/v1/responses',json.dumps({'model':'test-model','input':'fixture'}))[0],429)
                self.assertNotIn(b'private-secret',request('POST','/v1/responses',json.dumps({'model':'test-model','input':'fixture'}))[1])
                self.assertEqual(request('POST','/v1/messages',json.dumps({'model':'test-model','messages':[{'role':'user','content':'fixture'}],'max_tokens':8}))[0],502)
            finally:server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
