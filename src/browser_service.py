"""Ephemeral dedicated Chromium automation. Public origin only; actions require tickets."""
import asyncio,base64,http.server,json,os,secrets,sys,threading,time,urllib.request
from urllib.parse import urlsplit,urlunsplit,parse_qsl,urlencode
sys.path.insert(0,os.path.dirname(__file__))
from public_page import validate_url
from playwright.async_api import async_playwright
LOOP=asyncio.new_event_loop();SESSION=None;PENDING={};PW=None;BROWSER=None;LOCK=threading.Lock()
LIMITATIONS='Dedicated ephemeral Chromium, one approved public origin only. Cross-origin assets/popups/downloads/service workers are blocked. No user profile, credentials, host files or project mounts. Click/JavaScript executes only after approval. Page content/console is untrusted. Browser rendering is not a backend or comprehensive security audit.'

def sanitized_url(url):
    try:
        p=urlsplit(str(url)[:8192]);host=p.hostname or ''
        if ':' in host:host='['+host+']'
        if p.port:host+=':'+str(p.port)
        keys=[(key[:80],'[redacted]') for key,value in parse_qsl(p.query,keep_blank_values=True,max_num_fields=100)]
        return urlunsplit((p.scheme,host,p.path[:500],urlencode(keys),''))[:1200]
    except (ValueError,TypeError):return '[URL omitted]'

HTML_VIEW=r'''() => {
 const clone=document.documentElement.cloneNode(true);
 clone.querySelectorAll('input').forEach(el=>{el.removeAttribute('value');});
 clone.querySelectorAll('textarea').forEach(el=>{el.textContent='[form value omitted]';});
 clone.querySelectorAll('meta').forEach(el=>{if(/csrf|token|secret/i.test(el.getAttribute('name')||''))el.removeAttribute('content');});
 const html=clone.outerHTML;
 return {html:html.slice(0,20000),truncated:html.length>20000};
}'''
PERFORMANCE_VIEW=r'''() => {
 const nav=performance.getEntriesByType('navigation')[0];
 const names=['startTime','duration','redirectCount','domainLookupStart','domainLookupEnd','connectStart','connectEnd','secureConnectionStart','requestStart','responseStart','responseEnd','domInteractive','domContentLoadedEventStart','domContentLoadedEventEnd','domComplete','loadEventStart','loadEventEnd','transferSize','encodedBodySize','decodedBodySize'];
 const timing={}; if(nav)for(const name of names){const value=nav[name];if(typeof value==='number'&&Number.isFinite(value))timing[name]=value;}
 return {navigation:timing,counts:{elements:document.getElementsByTagName('*').length,images:document.images.length,links:document.links.length,forms:document.forms.length,scripts:document.scripts.length,resourceEntries:performance.getEntriesByType('resource').length},readyState:document.readyState};
}'''
def origin(url):
    clean,host,port=validate_url(url);return (clean.split(':',1)[0],host,port)
async def close_session():
    global SESSION
    previous=SESSION;SESSION=None
    PENDING.clear()
    if previous:await previous['context'].close()
async def initialize():
    global PW,BROWSER
    if BROWSER:return
    PW=await async_playwright().start()
    BROWSER=await PW.chromium.launch(headless=True,chromium_sandbox=True,env={k:v for k,v in os.environ.items() if k!='BROWSER_PROXY_TOKEN'},proxy={'server':'http://browser-egress:3128','bypass':'<-loopback>'},args=['--proxy-bypass-list=<-loopback>','--disable-quic','--disable-background-networking','--force-webrtc-ip-handling-policy=disable_non_proxied_udp','--disable-features=WebRtcHideLocalIpsWithMdns'])
async def snapshot():
    s=SESSION;p=s['page']
    return {'session':s['id'],'url':p.url,'title':await p.title(),'text':(await p.locator('body').inner_text(timeout=5000))[:12000],'links':await p.locator('a').evaluate_all('(nodes)=>nodes.slice(0,40).map(n=>({text:(n.innerText||"").slice(0,120),href:n.getAttribute("href")}))'),'buttons':await p.locator('button').evaluate_all('(nodes)=>nodes.slice(0,40).map(n=>({text:(n.innerText||n.getAttribute("aria-label")||"").slice(0,120)}))'),'console':s['console'][-50:],'scope':LIMITATIONS}
async def handle(obj):
    global SESSION
    action=obj.get('action')
    if action=='open':
        clean,_,_=validate_url(obj.get('url'));approved=origin(clean)
        await close_session();await initialize()
        def allow():
            req=urllib.request.Request('http://browser-egress:3129/allow',data=json.dumps({'url':clean}).encode(),headers={'Authorization':'Bearer '+os.environ['BROWSER_PROXY_TOKEN'],'Content-Type':'application/json'})
            with urllib.request.urlopen(req,timeout=10) as r:r.read(4096)
        await asyncio.to_thread(allow)
        context=await BROWSER.new_context(accept_downloads=False,service_workers='block',viewport={'width':1280,'height':800},ignore_https_errors=False)
        context.set_default_timeout(5000);context.set_default_navigation_timeout(20000)
        s={'id':secrets.token_urlsafe(16),'context':context,'created':time.monotonic(),'console':[],'network':[],'origin':approved};SESSION=s
        async def route(r):
            try:
                request=r.request
                if origin(request.url)!=approved or len(request.post_data_buffer or b'')>65536:await r.abort();return
                await r.continue_()
            except Exception:await r.abort()
        await context.route('**/*',route)
        async def websocket(route):await route.close(code=1008,reason='WebSocket disabled in inspection session')
        await context.route_web_socket('**/*',websocket)
        page=await context.new_page();s['page']=page
        def log(kind,text):
            s['console'].append({'type':kind,'text':str(text)[:2000]});s['console'][:]=s['console'][-50:]
        page.on('console',lambda msg:log(msg.type,msg.text));page.on('pageerror',lambda error:log('pageerror',error))
        def network(kind,request,status=None):
            record={'event':kind,'url':sanitized_url(request.url),'resource_type':request.resource_type[:40]}
            if status is not None:record['status']=status
            s['network'].append(record);s['network'][:]=s['network'][-80:]
        page.on('response',lambda response:network('response',response.request,response.status))
        page.on('requestfailed',lambda request:network('requestfailed',request))
        page.on('dialog',lambda dialog:dialog.dismiss())
        context.on('page',lambda popup:popup.close() if popup!=page else None)
        try:await page.goto(clean,wait_until='domcontentloaded');return await snapshot()
        except Exception as e:return {'session':s['id'],'url':page.url,'error':str(e)[:1000],'scope':LIMITATIONS}
    if not SESSION or time.monotonic()-SESSION['created']>=300:
        await close_session();raise ValueError('Session expired; open a public URL manually')
    s=SESSION;page=s['page']
    if obj.get('session') is not None and obj['session']!=s['id']:raise ValueError('Browser session changed; refresh the page snapshot')
    if action=='snapshot':return await snapshot()
    if action=='console':return {'session':s['id'],'console':s['console'][-50:]}
    if action=='html':
        result=await asyncio.wait_for(page.evaluate(HTML_VIEW),timeout=5)
        return {'session':s['id'],**result,'scope':'Rendered HTML view, maximum 20000 characters. Form input values/textarea content and recognizable CSRF/token metadata omitted. Other public page markup may contain ephemeral site data. Does not read cookies, storage or browser credentials. '+LIMITATIONS}
    if action=='network':return {'session':s['id'],'network':s['network'][-80:],'scope':'Last 80 response/requestfailed metadata events observed in this session only. Query values, userinfo and fragments omitted. URL paths may still contain public site identifiers. No request/response headers, cookies, authorization or bodies; no replay, scanning or extra requests. '+LIMITATIONS}
    if action=='performance':
        result=await asyncio.wait_for(page.evaluate(PERFORMANCE_VIEW),timeout=5)
        return {'session':s['id'],**result,'scope':'Read-only navigation timing and DOM counts from fixed predefined code. Observed one page/load, not a Lighthouse score or complete performance audit. '+LIMITATIONS}
    if action=='screenshot':
        image=await page.screenshot(type='jpeg',quality=55,full_page=False)
        if len(image)>512*1024:raise ValueError('Screenshot exceeds limit')
        return {'session':s['id'],'mime':'image/jpeg','base64':base64.b64encode(image).decode()}
    if action in ('propose_click','propose_js'):
        field='selector' if action=='propose_click' else 'script';value=obj.get(field)
        if not isinstance(value,str) or not value.strip() or len(value)>(500 if field=='selector' else 8000):raise ValueError('Invalid selector/script')
        if len(PENDING)>=20:raise ValueError('Too many pending browser actions')
        ticket=secrets.token_urlsafe(24);PENDING[ticket]={'session':s['id'],'action':action,field:value,'url':page.url}
        return {'session':s['id'],'pending':ticket,'ticket':ticket,'action':action,field:value,'preview':value,'requires_approval':True,'expires_in':max(0,int(300-(time.monotonic()-s['created'])))}
    if action=='apply':
        proposal=PENDING.pop(obj.get('ticket',''),None)
        if not proposal or proposal['session']!=s['id'] or proposal['url']!=page.url:raise ValueError('Proposal expired or page changed')
        if proposal['action']=='propose_click':await page.locator(proposal['selector']).click(timeout=5000)
        else:
            try:result=await asyncio.wait_for(page.evaluate(proposal['script']),timeout=5)
            except asyncio.TimeoutError:
                try:await asyncio.wait_for(close_session(),timeout=3)
                except asyncio.TimeoutError:pass
                raise ValueError('JavaScript exceeded 5 seconds; session closed')
            return {'session':s['id'],'applied':True,'result':str(result)[:8000],'scope':LIMITATIONS}
        return {'applied':True,**await snapshot()}
    if action=='discard':PENDING.pop(obj.get('ticket',''),None);return {'discarded':True}
    raise ValueError('Unknown action')
async def expire_loop():
    while True:
        await asyncio.sleep(10)
        if SESSION and time.monotonic()-SESSION['created']>=300:await close_session()
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a):pass
    def do_POST(self):
        status=200
        try:
            self.connection.settimeout(10);n=int(self.headers.get('Content-Length','0'))
            if self.path!='/rpc' or not 0<n<=32768:raise ValueError('Invalid request')
            raw=self.rfile.read(n)
            if len(raw)!=n:raise ValueError('Incomplete request')
            obj=json.loads(raw)
            if not isinstance(obj,dict):raise ValueError('Object required')
            if not LOCK.acquire(False):raise ValueError('Browser is busy')
            try:
                future=asyncio.run_coroutine_threadsafe(handle(obj),LOOP)
                try:result=future.result(timeout=40)
                except BaseException:future.cancel();raise
            finally:LOCK.release()
        except Exception as e:status=400;result={'error':str(e)[:1500]}
        data=json.dumps(result,ensure_ascii=False).encode();self.send_response(status);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
if __name__=='__main__':
    threading.Thread(target=LOOP.run_forever,daemon=True).start();asyncio.run_coroutine_threadsafe(expire_loop(),LOOP)
    http.server.ThreadingHTTPServer(('0.0.0.0',8093),Handler).serve_forever()
