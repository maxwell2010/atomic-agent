import os,pathlib,subprocess
ROOT=pathlib.Path(__file__).resolve().parents[1]
def build():
 if os.name!='nt':raise RuntimeError('Windows release build required')
 compiler=pathlib.Path(os.environ['SystemRoot'])/'Microsoft.NET/Framework64/v4.0.30319/csc.exe';target=ROOT/'updates/AtomicVerify.exe'
 subprocess.run([str(compiler),'/nologo','/target:exe','/optimize+','/out:'+str(target),str(ROOT/'updates/SignatureVerifier.cs')],check=True,capture_output=True)
 return target
if __name__=='__main__':print(build())
