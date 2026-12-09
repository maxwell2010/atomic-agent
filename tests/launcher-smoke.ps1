param([string]$PythonExe)
$ErrorActionPreference='Stop'
$repoRoot=Split-Path $PSScriptRoot -Parent
$testRoot=Join-Path ([IO.Path]::GetTempPath()) (('Atomic Launcher '+[char]0x0422+[char]0x0435+[char]0x0441+[char]0x0442+' ')+[Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $testRoot | Out-Null
try {
    $exe=Join-Path $testRoot 'Atomic Agent.exe'
    & (Join-Path $repoRoot 'tools\launcher\build.ps1') -OutFile $exe
    $check=Start-Process -FilePath $exe -ArgumentList '--self-test' -WindowStyle Hidden -PassThru -Wait
    if($check.ExitCode -ne 0){throw "Launcher self-test failed: $($check.ExitCode)"}
    $dryUpdate=Start-Process -FilePath $exe -ArgumentList '--update-once','--test-ui' -WindowStyle Hidden -PassThru -Wait
    if($dryUpdate.ExitCode -ne 0){throw "Launcher dry update test failed: $($dryUpdate.ExitCode)"}
    $parserChecked=$false
    if($PythonExe){
        if(-not(Test-Path -LiteralPath $PythonExe -PathType Leaf)){throw 'Explicit test Python executable is unavailable'}
        $help=& $PythonExe -I (Join-Path $repoRoot 'deploy.py') --help
        if($LASTEXITCODE -ne 0 -or -not(($help -join "`n").Contains('--provider-loopback-host'))){throw 'Deploy parser and native launcher disagree about the loopback flag'}
        $parserChecked=$true
    }
    [pscustomobject]@{passed=$true;scope='Windows native launcher validation and actual process argument roundtrip, Unicode/spaces/quotes/trailing slash; loopback=true/false argv construction; missing runtime/config; dry update-once branch; optional read-only deploy parser help; no services started or stopped';exitCode=$check.ExitCode;dryUpdateExitCode=$dryUpdate.ExitCode;deployParserChecked=$parserChecked}|ConvertTo-Json
} finally {
    $resolved=[IO.Path]::GetFullPath($testRoot)
    $allowed=[IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')+'\'
    if(-not $resolved.StartsWith($allowed,[StringComparison]::OrdinalIgnoreCase)){throw 'Refusing cleanup outside temp'}
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
