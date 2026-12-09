"""Maintenance safety tests; local mocks only, no Docker or model execution."""
import http.client
import http.server
import json
import pathlib
import sys
import threading
import unittest
import os
import hashlib
import stat
import tempfile
from unittest.mock import patch,MagicMock
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parents[1]))
from maintenance import MaintenanceGate,runner_status,initial_lease

class GateTests(unittest.TestCase):
    def test_startup_acknowledgement_validation(self):
        lease='A'*43;digest=hashlib.sha256(lease.encode()).hexdigest()
        env={'UPDATE_STARTUP_LEASE':lease,'UPDATE_STARTUP_ACK':'/update-control/'+digest+'.json'}
        with patch('maintenance.os.lstat',side_effect=FileNotFoundError):self.assertEqual(initial_lease(env),lease)
        with patch('maintenance.os.open') as opened:
            self.assertEqual(initial_lease({**env,'UPDATE_STARTUP_ACK':'/arbitrary/private.json'}),lease);opened.assert_not_called()
        with tempfile.TemporaryDirectory() as folder:
            file=pathlib.Path(folder)/'ack'
            real_open=os.open
            def open_fixture(path,flags):
                self.assertEqual(path,env['UPDATE_STARTUP_ACK']);return real_open(str(file),flags)
            directory=MagicMock(st_mode=stat.S_IFDIR|0o700,st_file_attributes=0)
            real_lstat=os.lstat
            with patch('maintenance.os.lstat',side_effect=lambda path:directory if path=='/update-control' else real_lstat(file)),patch('maintenance.os.open',side_effect=open_fixture):
                file.write_text(json.dumps({'released':digest}))
                self.assertIsNone(initial_lease(env))
                for content in ('{}','{"released":"wrong"}','invalid','x'*201):
                    file.write_text(content);self.assertEqual(initial_lease(env),lease)
                file.write_text(json.dumps({'released':digest}))
                with patch('maintenance.os.fstat',return_value=MagicMock(st_mode=stat.S_IFLNK,st_file_attributes=0)):
                    self.assertEqual(initial_lease(env),lease)
            with patch('maintenance.os.lstat',return_value=MagicMock(st_mode=stat.S_IFLNK,st_file_attributes=0)),patch('maintenance.os.open') as opened:
                self.assertEqual(initial_lease(env),lease);opened.assert_not_called()
        self.assertIsNone(initial_lease({'UPDATE_STARTUP_ACK':'/arbitrary'}))
    def test_startup_lease_nonexpiring_validation(self):
        now=[0.0];token='A'*43;gate=MaintenanceGate(clock=lambda:now[0],startup_lease=token)
        now[0]=1000000
        self.assertFalse(gate.enter());self.assertIsNone(gate.begin(lambda:(True,[])))
        status=gate.status(lambda:(True,[]));self.assertTrue(status['maintenance']);self.assertIsNone(status['leaseExpiresIn']);self.assertNotIn(token,json.dumps(status))
        self.assertFalse(gate.end('wrong'));self.assertTrue(gate.end(token));self.assertTrue(gate.enter());gate.leave()
        for invalid in ('','short','x'*129,'x'*32+'\n','bad space'*8):
            with self.subTest(value=invalid),self.assertRaises(ValueError):MaintenanceGate(startup_lease=invalid)
    def test_active_lease_end_and_ttl(self):
        now=[0.0];gate=MaintenanceGate(clock=lambda:now[0])
        self.assertTrue(gate.enter());self.assertIsNone(gate.begin(lambda:(True,[])));gate.leave()
        lease=gate.begin(lambda:(True,[]));self.assertTrue(lease)
        self.assertFalse(gate.enter());self.assertFalse(gate.end('wrong'))
        self.assertTrue(gate.end(lease['lease']));self.assertTrue(gate.enter());gate.leave()
        gate.begin(lambda:(True,[]));now[0]=181;self.assertTrue(gate.enter());gate.leave()
        self.assertTrue(gate.status(lambda:(True,[]))['idle'])
    def test_busy_unknown_and_probe_race(self):
        gate=MaintenanceGate()
        for result in ((True,['python']),(False,['rust'])):
            self.assertIsNone(gate.begin(lambda:result));self.assertTrue(gate.enter());gate.leave()
        entered=threading.Event();release=threading.Event();answer=[]
        def probe():entered.set();release.wait(2);return True,[]
        thread=threading.Thread(target=lambda:answer.append(gate.begin(probe)));thread.start();self.assertTrue(entered.wait(2))
        self.assertFalse(gate.enter());release.set();thread.join();self.assertTrue(answer[0])
    def test_runner_health_fail_closed(self):
        self.assertEqual(runner_status(False),(True,[]))
        with patch('maintenance.http.client.HTTPConnection') as conn:
            reply=conn.return_value.getresponse.return_value;reply.status=200
            reply.read.return_value=b'{"ready":true,"busy":false,"active_jobs":0}'
            self.assertEqual(runner_status(True),(True,[]))
            reply.read.return_value=b'{"ready":true}'
            ready,busy=runner_status(True);self.assertFalse(ready);self.assertEqual(len(busy),5)
            reply.read.return_value=b'{"ready":true,"busy":true,"active_jobs":1}'
            ready,busy=runner_status(True);self.assertTrue(ready);self.assertEqual(len(busy),5)
    def test_gateway_long_request_and_authorization(self):
        import proxy_v2
        gate=MaintenanceGate();started=threading.Event();release=threading.Event()
        class FakeProvider:
            model='fixture'
            def validate_model(self,model):
                if model!='fixture':raise ValueError('Unknown fixture model')
                return model
            def open(self,*args):
                started.set();release.wait(3)
                conn=MagicMock();response=MagicMock();response.status=200;response.getheader.return_value='application/json'
                return conn,response
            def chunks(self,response):yield b'{"fixture":true}'
        with patch.object(proxy_v2,'MAINTENANCE',gate),patch.object(proxy_v2,'PROVIDER',FakeProvider()),patch.object(proxy_v2,'probe_runners',return_value=(True,[])):
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),proxy_v2.Proxy)
            thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def request(method,path,obj=None,token=True):
                c=http.client.HTTPConnection('127.0.0.1',server.server_port,timeout=5)
                headers={'Host':'127.0.0.1:8088','Content-Type':'application/json'}
                if token:headers['X-Workspace-Token']=proxy_v2.WORKSPACE_TOKEN
                c.request(method,path,json.dumps(obj) if obj is not None else None,headers)
                res=c.getresponse();data=json.loads(res.read());status=res.status;c.close();return status,data
            try:
                self.assertEqual(request('GET','/workspace/update-status',token=False)[0],403)
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'begin'},token=False)[0],403)
                active=threading.Thread(target=lambda:request('POST','/v1/chat/completions',{'model':'fixture','messages':[{'role':'user','content':'fixture'}],'max_tokens':8}));active.start();self.assertTrue(started.wait(2))
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'begin'})[0],409)
                self.assertEqual(request('GET','/workspace/update-status')[1]['activeRequests'],1)
                release.set();active.join()
                status,lease=request('POST','/workspace/update-lock',{'action':'begin'});self.assertEqual(status,200)
                self.assertEqual(request('POST','/workspace/tool',{'action':'write','path':'x','content':'fixture'})[0],503)
                self.assertEqual(request('POST','/v1/chat/completions',{})[0],503)
                self.assertEqual(request('GET','/workspace/session')[0],200)
                status,data=request('GET','/workspace/update-status');self.assertEqual(status,200);self.assertTrue(data['maintenance']);self.assertNotIn('lease',data)
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'end','lease':'wrong'})[0],409)
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'end','lease':lease['lease']})[0],200)
                self.assertTrue(request('GET','/workspace/update-status')[1]['idle'])
            finally:release.set();server.shutdown();server.server_close();thread.join()

    def test_startup_locked_gateway_health_and_session_stay_available(self):
        import proxy_v2
        token='startup_fixture_lease_12345678901234567890';gate=MaintenanceGate(startup_lease=token)
        provider=MagicMock();provider.health.return_value=(200,{'status':'ok','loaded':True})
        with patch.object(proxy_v2,'MAINTENANCE',gate),patch.object(proxy_v2,'PROVIDER',provider),patch.object(proxy_v2,'probe_runners',return_value=(True,[])):
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),proxy_v2.Proxy)
            thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def request(method,path,obj=None):
                client=http.client.HTTPConnection('127.0.0.1',server.server_port,timeout=3)
                headers={'Host':'127.0.0.1:8088','Content-Type':'application/json','X-Workspace-Token':proxy_v2.WORKSPACE_TOKEN}
                client.request(method,path,json.dumps(obj) if obj is not None else None,headers)
                response=client.getresponse();data=json.loads(response.read());status=response.status;client.close();return status,data
            try:
                self.assertEqual(request('GET','/health')[0],200)
                self.assertEqual(request('GET','/workspace/session')[0],200)
                self.assertEqual(request('POST','/v1/chat/completions',{})[0],503)
                self.assertEqual(request('POST','/workspace/tool',{'action':'write'})[0],503)
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'end','lease':'wrong'})[0],409)
                self.assertIsNone(request('GET','/workspace/update-status')[1]['leaseExpiresIn'])
                self.assertEqual(request('POST','/workspace/update-lock',{'action':'end','lease':token})[0],200)
                self.assertTrue(request('GET','/workspace/update-status')[1]['idle'])
                self.assertTrue(gate.enter());gate.leave()
                provider.open.assert_not_called()
            finally:server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
