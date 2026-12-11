"""Bounded approved-page reads. Every browser/network operation is a local mock."""
import sys, pathlib, types, unittest
from unittest.mock import AsyncMock, Mock, patch

sys.path.insert(0,str(pathlib.Path(__file__).resolve().parents[1]))
try:
    import playwright.async_api
except ImportError:
    package=types.ModuleType('playwright');module=types.ModuleType('playwright.async_api')
    module.async_playwright=Mock(side_effect=RuntimeError('No browser in unit tests'))
    sys.modules.setdefault('playwright',package);sys.modules.setdefault('playwright.async_api',module)
import browser_service as B

class BrowserRead(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.saved=B.SESSION;B.SESSION=None;B.PENDING.clear()
        self.page=types.SimpleNamespace(url='https://example.com/allowed',on=Mock(),
            goto=AsyncMock(),evaluate=AsyncMock(return_value={'html':'SAFE','truncated':False}))
        self.context=types.SimpleNamespace(set_default_timeout=Mock(),set_default_navigation_timeout=Mock(),
            route=AsyncMock(),route_web_socket=AsyncMock(),new_page=AsyncMock(return_value=self.page),on=Mock(),close=AsyncMock())
        self.browser=types.SimpleNamespace(new_context=AsyncMock(return_value=self.context))
        self.patches=[patch.object(B,'BROWSER',self.browser),patch.object(B,'initialize',new_callable=AsyncMock),
            patch.object(B,'snapshot',new_callable=AsyncMock,return_value={'text':'SAFE'}),
            patch.object(B.urllib.request,'urlopen',return_value=Mock(__enter__=Mock(return_value=Mock(read=Mock(return_value=b'{}'))),__exit__=Mock(return_value=False))),
            patch.dict(B.os.environ,{'BROWSER_PROXY_TOKEN':'synthetic-local-test'})]
        for p in self.patches:p.start()
    async def asyncTearDown(self):
        for p in reversed(self.patches):p.stop()
        B.SESSION=self.saved;B.PENDING.clear()
    def session(self,created=100,url='https://example.com/allowed'):
        return {'id':'old','context':self.context,'page':self.page,'created':created,'console':[],'network':[],
            'origin':('https','example.com',443),'requested_url':url}
    async def test_missing_session_opens_exactly_once_and_returns_html(self):
        result=await B.handle({'action':'html','url':'https://example.com/allowed'})
        self.page.goto.assert_awaited_once_with('https://example.com/allowed',wait_until='domcontentloaded')
        self.assertEqual(result['html'],'SAFE');self.assertEqual(B.SESSION['requested_url'],'https://example.com/allowed')
        self.assertFalse(self.browser.new_context.await_args.kwargs['ignore_https_errors'])
    async def test_unexpired_same_request_reuses_session_and_never_extends_ttl(self):
        B.SESSION=self.session()
        with patch.object(B,'time',types.SimpleNamespace(monotonic=lambda:399)):
            await B.handle({'action':'html','url':'https://example.com/allowed'})
            await B.handle({'action':'console','url':'https://example.com/allowed'})
            await B.handle({'action':'html'})
        self.assertEqual(B.SESSION['created'],100);self.page.goto.assert_not_awaited();self.context.close.assert_not_awaited()
    async def test_expired_session_opens_once_and_clears_old_tickets(self):
        B.SESSION=self.session();B.PENDING['stale']={'session':'old'}
        with patch.object(B,'time',types.SimpleNamespace(monotonic=lambda:400)):
            result=await B.handle({'action':'html','url':'https://example.com/allowed'})
        self.context.close.assert_awaited_once();self.page.goto.assert_awaited_once();self.assertEqual(B.PENDING,{})
        self.assertEqual(result['html'],'SAFE');self.assertEqual(B.SESSION['created'],400)
    async def test_different_exact_url_opens_once_even_on_same_origin(self):
        B.SESSION=self.session(created=B.time.monotonic())
        await B.handle({'action':'network','url':'https://example.com/other'})
        self.page.goto.assert_awaited_once_with('https://example.com/other',wait_until='domcontentloaded')
    async def test_no_url_expired_fails_and_does_not_infer_or_retry(self):
        B.SESSION=self.session()
        with patch.object(B,'time',types.SimpleNamespace(monotonic=lambda:400)),self.assertRaisesRegex(ValueError,'Session expired'):
            await B.handle({'action':'html'})
        self.page.goto.assert_not_awaited();self.assertIsNone(B.SESSION)
    async def test_invalid_or_private_url_keeps_current_session_and_never_opens(self):
        current=self.session(created=B.time.monotonic());B.SESSION=current
        for url in ('file:///etc/passwd','http://127.0.0.1/','https://user:pass@example.com/','https://example.internal/','https://example.com:444/',None):
            with self.subTest(url=url),self.assertRaises(ValueError):await B.handle({'action':'html','url':url})
        self.page.goto.assert_not_awaited();self.context.close.assert_not_awaited();self.assertIs(B.SESSION,current)
    async def test_failed_open_never_returns_html_or_keeps_partial_session(self):
        self.page.goto.side_effect=RuntimeError('synthetic navigation failure SECRET')
        with self.assertRaisesRegex(ValueError,'^Browser page open failed; no read result$'):
            await B.handle({'action':'html','url':'https://example.com/allowed'})
        self.page.goto.assert_awaited_once();self.page.evaluate.assert_not_awaited();self.assertIsNone(B.SESSION)
    async def test_origin_guard_and_websocket_policy_are_preserved(self):
        await B.handle({'action':'performance','url':'https://example.com/allowed'})
        route=self.context.route.await_args.args[1]
        request=types.SimpleNamespace(url='https://other.example/path',post_data_buffer=None)
        blocked=types.SimpleNamespace(request=request,abort=AsyncMock(),continue_=AsyncMock())
        await route(blocked);blocked.abort.assert_awaited_once();blocked.continue_.assert_not_awaited()
        request.url='http://127.0.0.1/'
        await route(blocked);self.assertEqual(blocked.abort.await_count,2)
        socket=types.SimpleNamespace(close=AsyncMock());await self.context.route_web_socket.await_args.args[1](socket)
        socket.close.assert_awaited_once()
    async def test_url_on_interactive_action_cannot_auto_open_or_bypass_confirmation(self):
        with self.assertRaisesRegex(ValueError,'Session expired'):
            await B.handle({'action':'apply','url':'https://example.com/allowed','ticket':'invented'})
        self.page.goto.assert_not_awaited()

if __name__=='__main__':unittest.main()
