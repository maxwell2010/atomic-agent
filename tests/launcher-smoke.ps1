param()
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
    [pscustomobject]@{passed=$true;scope='Windows native launcher validation and actual process argument roundtrip, Unicode/spaces/quotes/trailing slash; missing runtime/config; dry update-once branch; no deployment commands or Docker launches';exitCode=$check.ExitCode;dryUpdateExitCode=$dryUpdate.ExitCode}|ConvertTo-Json
} finally {
    $resolved=[IO.Path]::GetFullPath($testRoot)
    $allowed=[IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')+'\'
    if(-not $resolved.StartsWith($allowed,[StringComparison]::OrdinalIgnoreCase)){throw 'Refusing cleanup outside temp'}
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
