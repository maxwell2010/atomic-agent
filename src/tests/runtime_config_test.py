"""Local HTTP contract checks; no upstream, model, browser or runner is called."""
import http.client
import http.server
import json
import os
import pathlib
import sys
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from runtime_config import load_config

class RuntimeConfigTests(unittest.TestCase):
    def test_validation(self):
        self.assertEqual(load_config({'MODEL_ID':'test-model'})['public']['modelId'], 'test-model')
        for key,value in [('MODEL_ID',''),('MODEL_ID','bad\n'),('UPSTREAM_HOST','http://key@host'),('UPSTREAM_HOST','host/path'),('UPSTREAM_PORT','0'),('UPSTREAM_PORT','65536'),('EXECUTION_BACKEND','native'),('WORKSPACE_ROOT','relative'),('WORKSPACE_ROOT',('D'+':'+chr(92)+'a'+chr(92)+'..'+chr(92)+'b')),('BROWSER_ENABLED','yes')]:
            with self.subTest(key=key,value=value), self.assertRaises(ValueError):
                load_config({key:value})

    def test_disabled_http_contract(self):
        with patch.dict(os.environ, {'EXECUTION_BACKEND':'disabled','BROWSER_ENABLED':'false','MODEL_ID':'vendor/alternative','WORKSPACE_ROOT':('E'+':'+chr(92)+'Projects')}):
            import proxy_v2
            config=load_config()
        with patch.object(proxy_v2,'RUNTIME_CONFIG',config):
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),proxy_v2.Proxy)
            thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def request(method,path,body=None,token=None):
                conn=http.client.HTTPConnection('127.0.0.1',server.server_port,timeout=3)
                headers={'Host':'127.0.0.1:8088','Content-Type':'application/json'}
                if token:headers['X-Workspace-Token']=token
                conn.request(method,path,json.dumps(body) if body is not None else None,headers)
                response=conn.getresponse();data=json.loads(response.read());conn.close();return response.status,data
            try:
                status,cfg=request('GET','/client-config')
                self.assertEqual(status,200);self.assertEqual(cfg['modelId'],'vendor/alternative')
                self.assertEqual(cfg['workspaceRoot'],('E'+':'+chr(92)+'Projects'))
                self.assertFalse(cfg['capabilities']['execution']);self.assertFalse(cfg['capabilities']['browser'])
                self.assertEqual(set(cfg),{'modelId','modelLabel','workspaceRoot','executionBackend','capabilities','contextLimit','outputLimit'})
                status,session=request('GET','/workspace/session');self.assertEqual(status,200)
                self.assertEqual(session['root'],('E'+':'+chr(92)+'Projects'))
                with patch('http.client.HTTPConnection', wraps=http.client.HTTPConnection) as connection:
                    for endpoint in ('run','run-status','run-cancel','browser'):
                        status,data=request('POST','/workspace/'+endpoint,{'runtime':'python','action':'snapshot'},session['token'])
                        self.assertEqual(status,503)
                    self.assertTrue(all(call.args[0]=='127.0.0.1' for call in connection.call_args_list))
                self.assertEqual(request('GET','/not-a-route')[0],404)
            finally:
                server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
