param(
 [Parameter(Mandatory=$true)][string]$InstallDir,
 [Parameter(Mandatory=$true)][string]$WorkspaceRoot,
 [Parameter(Mandatory=$true)][string]$ProviderBaseUrl,
 [Parameter(Mandatory=$true)][string]$ModelId,
 [ValidateSet('check','prepare')][string]$Mode='check',
 [ValidateSet('disabled','docker')][string]$ExecutionBackend='disabled'
)
$ErrorActionPreference='Stop'
$pythonCommand=Get-Command python -ErrorAction Stop
& $pythonCommand.Source (Join-Path $PSScriptRoot 'deploy.py') --mode $Mode --install-dir $InstallDir --workspace $WorkspaceRoot --provider $ProviderBaseUrl --model $ModelId --execution-backend $ExecutionBackend
if ($LASTEXITCODE -ne 0) { throw 'Checks failed. No software or containers were installed.' }
