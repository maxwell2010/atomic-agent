"""Saved-file preview boundaries. Optional live Chromium tests run only in isolated CI."""
import asyncio
import importlib.util
import io
import json
import os
import pathlib
import sys
import types
import unittest
from unittest.mock import AsyncMock, Mock, patch

SOURCE=pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0,str(SOURCE))
try:
    import playwright.async_api
    HAS_PLAYWRIGHT=True
except ImportError:
    HAS_PLAYWRIGHT=False
    package=types.ModuleType('playwright');module=types.ModuleType('playwright.async_api')
    module.async_playwright=Mock(side_effect=RuntimeError('Playwright unavailable in unit tests'))
    sys.modules.setdefault('playwright',package);sys.modules.setdefault('playwright.async_api',module)
import browser_service as B

def request(content='SAFE',kind='text',name='example.txt'):
    return {'action':'preview_file','name':name,'format':kind,'content':content}

class PreviewValidation(unittest.TestCase):
    def test_code_escaped_not_inserted_as_markup(self):
        document=B.preview_document(request('<script>AUDIT_SENTINEL</script>'))
        self.assertIn('&lt;script&gt;',document);self.assertNotIn('<script>',document)
        self.assertIn("default-src 'none'",document)
    def test_html_is_in_empty_sandbox_and_srcdoc_attribute_is_escaped(self):
        document=B.preview_document(request('</iframe><script>AUDIT_SENTINEL</script>','html','test.html'))
        self.assertIn('sandbox=""',document);self.assertIn('referrerpolicy="no-referrer"',document)
        self.assertIn('&lt;/iframe&gt;',document);self.assertEqual(document.count('</iframe>'),1)
        self.assertIn("form-action 'none'",document);self.assertIn("base-uri 'none'",document)
    def test_display_name_never_accepts_host_path(self):
        for name in ('../x','x/y','x\\y','C:x','file:///etc/passwd','..','.','x\x00','x.','x ','<script>'):
            with self.subTest(name=name),self.assertRaises(ValueError):B.preview_document(request(name=name))
    def test_content_and_utf8_budgets(self):
        B.preview_document(request('я'*(B.PREVIEW_LIMIT//2)))
        for content in ('я'*(B.PREVIEW_LIMIT//2+1),'x'*(B.PREVIEW_LIMIT+1),'a\x00b','\ud800',42):
            with self.assertRaises(ValueError):B.preview_document(request(content))
    def test_strict_fields_and_format(self):
        for obj in ({**request(),'url':'http://example.invalid'}, {**request(),'path':'x'},
                    {**request(),'format':'javascript'}, {k:v for k,v in request().items() if k!='name'}):
            with self.assertRaises(ValueError):B.preview_document(obj)
    def test_unicode_rpc_serialization_fits_wire_budget(self):
        raw=json.dumps(request('я'*(B.PREVIEW_LIMIT//2)),ensure_ascii=False).encode('utf-8')
        self.assertLess(len(raw),B.RPC_LIMIT)

class PreviewIsolation(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.previous=B.SESSION;B.SESSION=None;B.PENDING.clear()
    async def asyncTearDown(self):
        B.SESSION=self.previous;B.PENDING.clear()
    async def test_invalid_preview_does_not_close_current_site(self):
        with patch.object(B,'close_session',new_callable=AsyncMock) as close:
            with self.assertRaises(ValueError):await B.handle({**request(),'name':'../x'})
            close.assert_not_awaited()
    async def test_preview_context_and_network_denials(self):
        page=types.SimpleNamespace(on=Mock(),set_content=AsyncMock(),screenshot=AsyncMock(return_value=b'jpeg'))
        context=types.SimpleNamespace(set_default_timeout=Mock(),set_default_navigation_timeout=Mock(),
            route=AsyncMock(),route_web_socket=AsyncMock(),new_page=AsyncMock(return_value=page),on=Mock(),close=AsyncMock())
        browser=types.SimpleNamespace(new_context=AsyncMock(return_value=context))
        with patch.object(B,'BROWSER',browser),patch.object(B,'initialize',new_callable=AsyncMock),\
             patch.object(B,'snapshot',new_callable=AsyncMock,return_value={'text':'SAFE'}):
            result=await B.handle(request())
        options=browser.new_context.await_args.kwargs
        self.assertFalse(options['java_script_enabled']);self.assertFalse(options['accept_downloads'])
        self.assertEqual(options['service_workers'],'block');self.assertEqual(B.SESSION['kind'],'preview')
        self.assertEqual(result['mime'],'image/jpeg');self.assertEqual(result['base64'],'anBlZw==')
        denied=context.route.await_args.args[1]
        route=types.SimpleNamespace(request=types.SimpleNamespace(resource_type='image'),abort=AsyncMock(),continue_=AsyncMock())
        await denied(route);route.abort.assert_awaited_once();route.continue_.assert_not_awaited()
        socket=types.SimpleNamespace(close=AsyncMock());await context.route_web_socket.await_args.args[1](socket)
        socket.close.assert_awaited_once()
    async def test_preview_denies_tickets_click_js_apply(self):
        B.SESSION={'kind':'preview','created':B.time.monotonic(),'id':'preview','page':object()}
        B.PENDING['old']={'session':'old'}
        for action in ('propose_js','propose_click','apply','discard','unknown'):
            with self.subTest(action=action),self.assertRaisesRegex(ValueError,'Interactive actions'):
                await B.handle({'action':action,'ticket':'old','script':'AUDIT_SENTINEL','selector':'button'})
        self.assertEqual(B.PENDING,{'old':{'session':'old'}})

class PreviewGateway(unittest.TestCase):
    def test_gateway_preserves_unicode_without_wire_expansion(self):
        import proxy_v2
        payload=request('я'*(B.PREVIEW_LIMIT//2))
        raw=json.dumps(payload,ensure_ascii=False).encode('utf-8')
        handler=proxy_v2.Proxy.__new__(proxy_v2.Proxy)
        handler.command='POST';handler.headers={'Host':'127.0.0.1:8088','Content-Type':'application/json',
            'Content-Length':str(len(raw)),'X-Workspace-Token':'fixture-token'}
        handler.connection=types.SimpleNamespace(settimeout=Mock());handler.rfile=io.BytesIO(raw);handler.wfile=io.BytesIO()
        handler.send_response=Mock();handler.send_header=Mock();handler.end_headers=Mock();handler.reject=Mock()
        connection=Mock();connection.getresponse.return_value.status=200;connection.getresponse.return_value.read.return_value=b'{}'
        config={'public':{'capabilities':{'browser':True}}}
        with patch.object(proxy_v2,'WORKSPACE_TOKEN','fixture-token'),patch.object(proxy_v2,'RUNTIME_CONFIG',config),\
             patch('proxy_v2.http.client.HTTPConnection',return_value=connection) as construct:
            handler.workspace('/workspace/browser')
        construct.assert_called_once_with('browser',8093,timeout=60)
        sent=connection.request.call_args.args[2]
        self.assertEqual(json.loads(sent),payload);self.assertLess(len(sent),B.RPC_LIMIT)
        self.assertIn('я'.encode(),sent);handler.reject.assert_not_called();handler.send_response.assert_called_once_with(200)

@unittest.skipUnless(HAS_PLAYWRIGHT and os.environ.get('ATOMIC_BROWSER_PREVIEW_LIVE')=='1',
                     'Live Chromium requires explicit isolated test environment')
class PreviewChromium(unittest.IsolatedAsyncioTestCase):
    async def asyncTearDown(self):
        await B.close_session()
        if B.BROWSER:await B.BROWSER.close();B.BROWSER=None
        if B.PW:await B.PW.stop();B.PW=None
    async def test_plain_code_visible_without_execution(self):
        result=await B.handle(request('<script>document.body.innerText="PWN"</script>'))
        self.assertIn('<script>',result['text']);self.assertTrue(result['base64'])
    async def test_html_scripts_network_and_interactive_rpc_disabled(self):
        result=await B.handle(request('<div id="safe">SAFE</div><script>document.getElementById("safe").textContent="PWN"</script>'
            '<img src="http://127.0.0.1:9/no-network"><form action="http://127.0.0.1:9"><button>Send</button></form>', 'html','preview.html'))
        self.assertIn('SAFE',result['text']);self.assertNotIn('PWN',result['text'])
        frame=B.view_target(B.SESSION)
        self.assertEqual(await frame.locator('#safe').inner_text(),'SAFE')
        self.assertEqual(await frame.evaluate('performance.getEntriesByType("resource").filter(x=>x.transferSize>0).length'),0)
        for action in ('propose_click','propose_js','apply'):
            with self.assertRaises(ValueError):await B.handle({'action':action,'selector':'button','script':'1','ticket':'x'})
        self.assertIn('html',await B.handle({'action':'html'}))
        self.assertIn('counts',await B.handle({'action':'performance'}))

if __name__=='__main__':unittest.main()
