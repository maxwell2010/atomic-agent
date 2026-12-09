"""Bounded OpenAI-compatible transport. No redirects, no request-body logging."""
import http.client
import json
import os
import pathlib
import ssl

MAX_RESPONSE_BYTES=16*1024*1024
MAX_METADATA_BYTES=1024*1024

class ProviderError(Exception):
    pass

def load_api_key(env=None):
    env=os.environ if env is None else env
    file=env.get('PROVIDER_API_KEY_FILE','')
    key=env.get('PROVIDER_API_KEY','')
    if file:
        path=pathlib.Path(file)
        if not path.is_absolute():raise ValueError('Provider secret file must be absolute')
        try:
            with path.open('rb') as stream:raw=stream.read(4097)
            if len(raw)>4096:raise ValueError()
            key=raw.decode('utf-8').strip()
            if not key:raise ValueError()
        except (OSError,ValueError):raise ValueError('Provider secret file is unavailable or invalid') from None
    if not isinstance(key,str) or len(key)>4096 or any(ord(c)<33 or ord(c)>126 for c in key):
        raise ValueError('Invalid provider credential')
    return key

class Provider:
    def __init__(self,config,api_key=''):
        self.settings=config['provider'];self.model=config['public']['modelId'];self.api_key=api_key
        if api_key and self.settings['scheme']=='http' and self.settings['host'] not in ('127.0.0.1','localhost','::1','host.docker.internal','model-provider'):
            raise ValueError('Authenticated external providers require HTTPS')

    def open(self,method,path,body=None):
        if path.startswith('/v1/'):
            target=self.settings['basePath']+path[3:]
        elif path in ('/health','/props'):
            target=path
        else:raise ProviderError('Unsupported provider route')
        kwargs={'timeout':1800}
        cls=http.client.HTTPConnection
        if self.settings['scheme']=='https':
            cls=http.client.HTTPSConnection;kwargs['context']=ssl.create_default_context()
        conn=cls(self.settings['host'],self.settings['port'],**kwargs)
        headers={'Content-Type':'application/json','Accept':'application/json, text/event-stream'}
        if self.settings.get('loopbackHost'):
            if self.settings['host']!='host.docker.internal':
                conn.close();raise ProviderError('Invalid loopback Host override')
            headers['Host']='127.0.0.1:'+str(self.settings['port'])
        if self.api_key:headers['Authorization']='Bearer '+self.api_key
        try:
            conn.request(method,target,body=body,headers=headers)
            response=conn.getresponse()
            if 300<=response.status<400:
                raise ProviderError('Provider redirects are not allowed')
            return conn,response
        except Exception:
            conn.close();raise

    def chunks(self,response,limit=MAX_RESPONSE_BYTES):
        secret=self.api_key.encode();pending=b'';size=0
        while True:
            chunk=response.read1(65536)
            if not chunk:break
            size+=len(chunk)
            if size>limit:raise ProviderError('Provider response limit exceeded')
            pending+=chunk
            if secret:
                pending=pending.replace(secret,b'[REDACTED]')
                keep=min(len(secret)-1,len(pending))
            else:keep=0
            take=len(pending)-keep
            if take:yield pending[:take];pending=pending[take:]
        if pending:yield pending.replace(secret,b'[REDACTED]') if secret else pending

    def health(self):
        conn,response=self.open('GET','/health')
        try:
            fallback=response.status in (404,405,501)
            if response.status==200:
                try:data=json.loads(b''.join(self.chunks(response,MAX_METADATA_BYTES)))
                except (ValueError,TypeError):data=None
                if isinstance(data,dict) and ('loaded' in data or data.get('status') in ('ok','ready','loading','error')):
                    ready=data.get('loaded') is not False and data.get('status') not in ('loading','error')
                    return (200 if ready else 503),{'status':'ok' if ready else 'loading','loaded':ready,'model':self.model}
                fallback=True
        finally:conn.close()
        if not fallback:raise ProviderError('Provider health check failed')
        conn,response=self.open('GET','/v1/models')
        try:
            if response.status!=200:raise ProviderError('Provider model listing failed')
            data=json.loads(b''.join(self.chunks(response,MAX_METADATA_BYTES)))
            ready=isinstance(data,dict) and any(isinstance(item,dict) and item.get('id')==self.model for item in data.get('data',[]) if isinstance(data.get('data'),list))
            return (200 if ready else 503),{'status':'ok' if ready else 'error','loaded':ready,'model':self.model}
        except (ValueError,TypeError):raise ProviderError('Invalid provider models response') from None
        finally:conn.close()
