"""Ephemeral dedicated Chromium automation. Public origin only; actions require tickets."""
import asyncio,base64,html,http.server,json,os,secrets,sys,threading,time,urllib.request
from urllib.parse import urlsplit,urlunsplit,parse_qsl,urlencode
sys.path.insert(0,os.path.dirname(__file__))
from public_page import validate_url
from playwright.async_api import async_playwright
LOOP=asyncio.new_event_loop();SESSION=None;PENDING={};PW=None;BROWSER=None;LOCK=threading.Lock()
LIMITATIONS='Dedicated ephemeral Chromium, one approved public origin only. Cross-origin assets/popups/downloads/service workers are blocked. No user profile, credentials, host files or project mounts. Click/JavaScript executes only after approval. Page content/console is untrusted. Browser rendering is not a backend or comprehensive security audit.'
PREVIEW_LIMIT=128*1024
RPC_LIMIT=256*1024
PREVIEW_SCOPE='Manual saved-file preview in ephemeral Chromium. No host paths or project mounts. JavaScript, network, forms, popups, downloads and interactive actions are disabled. File content is untrusted.'

def preview_document(obj):
    if set(obj)!={'action','name','format','content'} or obj.get('action')!='preview_file':raise ValueError('Invalid preview fields')
    name=obj.get('name');kind=obj.get('format');content=obj.get('content')
    if not isinstance(name,str) or not name or name in ('.','..') or name.endswith((' ','.')) or any(ord(c)<32 or ord(c)==127 or c in '/\\:<>"|?*' for c in name):raise ValueError('Invalid preview name')
    try:
        if len(name.encode('utf-8'))>200:raise ValueError('Invalid preview name')
        if not isinstance(content,str) or '\x00' in content or len(content.encode('utf-8'))>PREVIEW_LIMIT:raise ValueError('Preview content must be UTF-8 text up to 128 KiB')
    except UnicodeError:raise ValueError('Invalid preview Unicode') from None
    if kind not in ('text','html'):raise ValueError('Invalid preview format')
    if kind=='text':
        return '<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; form-action \'none\'; base-uri \'none\'"><title>'+html.escape(name)+'</title><style>body{margin:20px;background:#fafafa;color:#202124}pre{white-space:pre-wrap;overflow-wrap:anywhere;font:14px/1.5 monospace}</style><pre>'+html.escape(content)+'</pre>'
    # The untrusted document has only the capabilities of an empty sandbox iframe.
    return '<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; frame-src about:; style-src \'unsafe-inline\'; form-action \'none\'; base-uri \'none\'"><title>'+html.escape(name)+'</title><style>body{margin:0}iframe{border:0;width:100vw;height:100vh}</style><iframe name="file-preview" sandbox="" referrerpolicy="no-referrer" srcdoc="'+html.escape(content,quote=True)+'"></iframe>'

async def preview_file(obj):
    global SESSION
    document=preview_document(obj)
    await close_session();await initialize()
    context=await BROWSER.new_context(java_script_enabled=False,accept_downloads=False,service_workers='block',viewport={'width':1280,'height':800},ignore_https_errors=False)
    context.set_default_timeout(5000);context.set_default_navigation_timeout(10000)
    s={'id':secrets.token_urlsafe(16),'kind':'preview','name':obj['name'],'format':obj['format'],'context':context,'created':time.monotonic(),'console':[],'network':[],'scope':PREVIEW_SCOPE};SESSION=s
    async def deny(route):
        s['network'].append({'event':'blocked','resource_type':route.request.resource_type[:40]});s['network'][:]=s['network'][-80:]
        await route.abort()
    async def deny_socket(route):await route.close(code=1008,reason='File preview network disabled')
    await context.route('**/*',deny);await context.route_web_socket('**/*',deny_socket)
    try:
        page=await context.new_page();s['page']=page
        page.on('dialog',lambda dialog:dialog.dismiss())
        page.on('download',lambda download:download.cancel())
        context.on('page',lambda popup:popup.close() if popup!=page else None)
        await page.set_content(document,wait_until='domcontentloaded',timeout=10000)
        if obj['format']=='html':
            element=await page.locator('iframe[name="file-preview"]').element_handle(timeout=5000)
            frame=await element.content_frame() if element else None
            if frame is None:raise ValueError('Preview frame did not load')
            await frame.locator('body').wait_for(state='attached',timeout=5000)
            s['view_frame']=frame
        result=await snapshot()
        image=await page.screenshot(type='jpeg',quality=55,full_page=False)
        if len(image)>512*1024:raise ValueError('Preview screenshot exceeds limit')
        return {**result,'name':obj['name'],'preview_file':True,'mime':'image/jpeg','base64':base64.b64encode(image).decode()}
    except Exception:
        await close_session();raise ValueError('File preview failed') from None

def view_target(s):
    return s['view_frame'] if s.get('kind')=='preview' and s.get('format')=='html' else s['page']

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
    s=SESSION;p=view_target(s)
    return {'session':s['id'],'url':'preview:'+s['name'] if s.get('kind')=='preview' else s['page'].url,'title':s['name'] if s.get('kind')=='preview' else await p.title(),'text':(await p.locator('body').inner_text(timeout=5000))[:12000],'links':await p.locator('a').evaluate_all('(nodes)=>nodes.slice(0,40).map(n=>({text:(n.innerText||"").slice(0,120),href:n.getAttribute("href")}))'),'buttons':await p.locator('button').evaluate_all('(nodes)=>nodes.slice(0,40).map(n=>({text:(n.innerText||n.getAttribute("aria-label")||"").slice(0,120)}))'),'console':s['console'][-50:],'scope':s.get('scope',LIMITATIONS)}
async def handle(obj):
    global SESSION
    action=obj.get('action')
    if action=='preview_file':return await preview_file(obj)
    if action=='open':
        clean,_,_=validate_url(obj.get('url'));approved=origin(clean)
        await close_session();await initialize()
        def allow():
            req=urllib.request.Request('http://browser-egress:3129/allow',data=json.dumps({'url':clean}).encode(),headers={'Authorization':'Bearer '+os.environ['BROWSER_PROXY_TOKEN'],'Content-Type':'application/json'})
            with urllib.request.urlopen(req,timeout=10) as r:r.read(4096)
        await asyncio.to_thread(allow)
        context=await BROWSER.new_context(accept_downloads=False,service_workers='block',viewport={'width':1280,'height':800},ignore_https_errors=False)
        context.set_default_timeout(5000);context.set_default_navigation_timeout(20000)
        s={'id':secrets.token_urlsafe(16),'context':context,'created':time.monotonic(),'console':[],'network':[],'origin':approved,'requested_url':clean};SESSION=s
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
    if action in ('snapshot','html','network','performance','console') and 'url' in obj:
        # Native model reads supply only an exact USER-approved URL; the browser
        # independently preserves its public-URL, egress and same-origin guards.
        # One open at most, no read retry and no extension of the five-minute TTL.
        clean,_,_=validate_url(obj['url'])
        if not SESSION or time.monotonic()-SESSION['created']>=300 or SESSION.get('requested_url')!=clean:
            opened=await handle({'action':'open','url':clean})
            if opened.get('error'):
                await close_session();raise ValueError('Browser page open failed; no read result')
    if not SESSION or time.monotonic()-SESSION['created']>=300:
        await close_session();raise ValueError('Session expired; open a public URL manually')
    s=SESSION;page=s['page']
    if obj.get('session') is not None and obj['session']!=s['id']:raise ValueError('Browser session changed; refresh the page snapshot')
    if s.get('kind')=='preview' and action not in ('snapshot','console','html','network','performance','screenshot'):raise ValueError('Interactive actions are disabled for file previews')
    if action=='snapshot':return await snapshot()
    if action=='console':return {'session':s['id'],'url':sanitized_url(page.url),'console':s['console'][-50:]}
    if action=='html':
        result=await asyncio.wait_for(view_target(s).evaluate(HTML_VIEW),timeout=5)
        return {'session':s['id'],'url':sanitized_url(page.url),**result,'scope':'Rendered HTML view, maximum 20000 characters. Form input values/textarea content and recognizable CSRF/token metadata omitted. Other public page markup may contain ephemeral site data. Does not read cookies, storage or browser credentials. '+s.get('scope',LIMITATIONS)}
    if action=='network':return {'session':s['id'],'url':sanitized_url(page.url),'network':s['network'][-80:],'scope':'Last 80 response/requestfailed metadata events observed in this session only. Query values, userinfo and fragments omitted. URL paths may still contain public site identifiers. No request/response headers, cookies, authorization or bodies; no replay, scanning or extra requests. '+s.get('scope',LIMITATIONS)}
    if action=='performance':
        result=await asyncio.wait_for(view_target(s).evaluate(PERFORMANCE_VIEW),timeout=5)
        return {'session':s['id'],'url':sanitized_url(page.url),**result,'scope':'Read-only navigation timing and DOM counts from fixed predefined code. Observed one page/load, not a Lighthouse score or complete performance audit. '+s.get('scope',LIMITATIONS)}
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
            if self.path!='/rpc' or not 0<n<=RPC_LIMIT:raise ValueError('Invalid request')
            raw=self.rfile.read(n)
            if len(raw)!=n:raise ValueError('Incomplete request')
            obj=json.loads(raw)
            if not isinstance(obj,dict):raise ValueError('Object required')
            if obj.get('action')!='preview_file' and n>32768:raise ValueError('Invalid request')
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
