param(
 [Parameter(Mandatory=$true)][ValidateSet('generate','sign','verify')][string]$Mode,
 [string]$KeyFile,[string]$PublicOut,[string]$InputFile,[string]$SignatureFile,
 [switch]$KeyFromEnvironment
)
$ErrorActionPreference='Stop'
$rsa=New-Object System.Security.Cryptography.RSACryptoServiceProvider(3072)
$rsa.PersistKeyInCsp=$false
try {
 if($Mode -eq 'generate') {
  if([IO.File]::Exists($KeyFile)){throw 'Key file already exists'}
  [IO.File]::WriteAllText($KeyFile,$rsa.ToXmlString($true),(New-Object Text.UTF8Encoding($false)))
  [IO.File]::WriteAllText($PublicOut,$rsa.ToXmlString($false),(New-Object Text.UTF8Encoding($false)))
  Write-Output 'Signing key generated; private value was not printed.'
 } else {
  $key=if($KeyFromEnvironment){$env:ATOMIC_RELEASE_SIGNING_KEY}else{[IO.File]::ReadAllText($KeyFile)}
  if([string]::IsNullOrWhiteSpace($key)){throw 'Signing/verification key missing'}
  $rsa.FromXmlString($key)
  $data=[IO.File]::ReadAllBytes($InputFile)
  if($Mode -eq 'sign') {
   $sig=$rsa.SignData($data,'SHA256');[IO.File]::WriteAllBytes($SignatureFile,$sig)
  } else {
   if($key -match '<(?:D|P|Q|DP|DQ|InverseQ)>'){throw 'Verification key must be public only'}
   if(-not $rsa.VerifyData($data,'SHA256',[IO.File]::ReadAllBytes($SignatureFile))){throw 'Signature verification failed'}
  }
 }
} catch {Write-Error 'Cryptographic operation failed';exit 1} finally {$rsa.Dispose()}
exit 0
