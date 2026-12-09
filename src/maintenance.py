"""Short, exclusive maintenance leases. Fail closed if runner status is unknown."""
import http.client
import json
import secrets
import re
import os
import stat
import hashlib
import threading
import time

RUNTIMES=('python','node','go','rust','typescript')

def initial_lease(env):
    lease=env.get('UPDATE_STARTUP_LEASE')
    if lease is None:return None
    if not isinstance(lease,str) or not re.fullmatch(r'[A-Za-z0-9_-]{32,128}',lease):
        raise ValueError('Invalid update startup lease')
    digest=hashlib.sha256(lease.encode()).hexdigest()
    path='/update-control/'+digest+'.json'
    if env.get('UPDATE_STARTUP_ACK')!=path:return lease
    try:
        parent=os.lstat('/update-control')
        if not stat.S_ISDIR(parent.st_mode) or getattr(parent,'st_file_attributes',0)&0x400:return lease
        entry=os.lstat(path)
        if not stat.S_ISREG(entry.st_mode) or getattr(entry,'st_file_attributes',0)&0x400:return lease
        fd=os.open(path,os.O_RDONLY|getattr(os,'O_NOFOLLOW',0)|getattr(os,'O_NONBLOCK',0))
        with os.fdopen(fd,'rb') as stream:
            info=os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or getattr(info,'st_file_attributes',0)&0x400:return lease
            data=stream.read(201)
        if len(data)<=200 and json.loads(data)=={'released':digest}:return None
    except (OSError,ValueError,TypeError):pass
    return lease

def runner_status(enabled):
    if not enabled:return True,[]
    ready=True;busy=[]
    for runtime in RUNTIMES:
        conn=http.client.HTTPConnection('runner-'+runtime,8091,timeout=2)
        try:
            conn.request('GET','/health');response=conn.getresponse();raw=response.read(16385)
            data=json.loads(raw) if len(raw)<=16384 else None
            valid=response.status==200 and isinstance(data,dict) and data.get('ready') is True and isinstance(data.get('busy'),bool) and type(data.get('active_jobs')) is int and data['active_jobs']>=0
            if not valid:ready=False;busy.append(runtime)
            elif data['busy'] or data['active_jobs']>0:busy.append(runtime)
        except (OSError,ValueError,http.client.HTTPException):ready=False;busy.append(runtime)
        finally:conn.close()
    return ready,busy

class MaintenanceGate:
    def __init__(self,ttl=180,clock=time.monotonic,startup_lease=None):
        if startup_lease is not None and (not isinstance(startup_lease,str) or not re.fullmatch(r'[A-Za-z0-9_-]{32,128}',startup_lease)):
            raise ValueError('Invalid update startup lease')
        self.lock=threading.RLock();self.active=0;self.lease=startup_lease;self.until=None if startup_lease is not None else 0;self.ttl=ttl;self.clock=clock
    def _expire(self):
        if self.lease is not None and self.until is not None and self.clock()>=self.until:self.lease=None;self.until=0
    def enter(self):
        with self.lock:
            self._expire()
            if self.lease is not None:return False
            self.active+=1;return True
    def leave(self):
        with self.lock:self.active=max(0,self.active-1)
    def status(self,probe):
        ready,busy=probe()
        with self.lock:
            self._expire()
            return {'idle':self.active==0 and self.lease is None and ready and not busy,'activeRequests':self.active,'runnersReady':ready,'busyRuntimes':busy,'maintenance':self.lease is not None,'leaseExpiresIn':None if self.lease is not None and self.until is None else max(0,int(self.until-self.clock())) if self.lease else 0}
    def begin(self,probe):
        with self.lock:
            self._expire()
            if self.active or self.lease is not None:return None
            token=secrets.token_urlsafe(32);self.lease=token;self.until=self.clock()+self.ttl
        try:ready,busy=probe()
        except Exception:ready=False;busy=['unknown']
        with self.lock:
            self._expire()
            if self.lease!=token:return None
            if not ready or busy:self.lease=None;self.until=0;return None
            return {'lease':token,'expiresIn':max(0,int(self.until-self.clock()))}
    def end(self,token):
        with self.lock:
            self._expire()
            if not isinstance(token,str) or not self.lease or not secrets.compare_digest(token,self.lease):return False
            self.lease=None;self.until=0;return True
