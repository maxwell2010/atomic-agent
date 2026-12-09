param([string]$OutFile)
$ErrorActionPreference='Stop'
$repoRoot=Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if(-not $OutFile){$OutFile=Join-Path $repoRoot 'Atomic Agent.exe'}
$compiler=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if(-not(Test-Path -LiteralPath $compiler)){throw 'Windows .NET Framework 4 compiler is required to build the launcher. Use a prebuilt Windows release otherwise.'}
& $compiler /nologo /target:winexe /codepage:65001 /reference:System.Windows.Forms.dll /reference:System.Drawing.dll /reference:System.Web.Extensions.dll /out:$OutFile (Join-Path $PSScriptRoot 'AtomicAgentLauncher.cs')
if($LASTEXITCODE -ne 0){throw 'Launcher compilation failed'}
Write-Output $OutFile
