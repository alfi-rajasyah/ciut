# Test scripts/install.ps1 with a server on this computer. The release does not
# have to be public. It changes PATH of the user, and changes it back at the end.
#
# Needs Python 3. Usage: scripts/test-install.ps1 <folder with release files>
param([Parameter(Mandatory)] [string] $Files)
$ErrorActionPreference = 'Stop'

$folder = Join-Path ([IO.Path]::GetTempPath()) "ciut-test-$([Guid]::NewGuid())"
Copy-Item $Files "$folder\release" -Recurse -Container
$environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$pathBefore = $environment.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
$sessionPath = $env:Path
$port = 18080
$server = Start-Process python "-m http.server $port --bind 127.0.0.1 --directory `"$folder\release`"" -PassThru -WindowStyle Hidden
$running = $null

function Assert($condition, $message) {
    if (-not $condition) { throw "FAILED: $message" }
}

function Install {
    Invoke-RestMethod "http://127.0.0.1:$port/install.ps1" | Invoke-Expression
}

function Get-UserPath {
    $environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
}

try {
    foreach ($attempt in 1..50) {
        try { Invoke-WebRequest "http://127.0.0.1:$port/SHA256SUMS" -UseBasicParsing | Out-Null; break } catch { Start-Sleep -Milliseconds 200 }
    }
    $env:CIUT_DOWNLOAD_URL = "http://127.0.0.1:$port"
    $env:CIUT_INSTALL_DIR = "$folder\program files"
    $program = "$folder\program files\ciut.exe"
    $environment.SetValue('Path', '%USERPROFILE%\ciut-test', 'ExpandString')

    Install
    Assert ((Get-Command ciut).Source -eq $program) 'the session does not find ciut'
    Assert ((Get-UserPath) -eq "%USERPROFILE%\ciut-test;$folder\program files") "PATH is wrong: $(Get-UserPath)"

    # An update while Ciut runs.
    $running = Start-Process $program 'serve --port 18081' -PassThru -WindowStyle Hidden
    Start-Sleep 2
    Assert (-not $running.HasExited) 'ciut serve does not run'
    $env:Path = $sessionPath
    Install
    Assert (-not $running.HasExited) 'the update stopped the running Ciut'
    & $program --version
    Assert ($LASTEXITCODE -eq 0) 'the updated Ciut does not start'
    Assert ((Get-UserPath) -eq "%USERPROFILE%\ciut-test;$folder\program files") 'an update sets PATH twice'
    $running.Kill()
    $running.WaitForExit()
    Install
    Assert (@(Get-ChildItem "$folder\program files").Count -eq 1) 'the script left files behind'

    # A damaged download must not replace the installed program.
    Set-Content $program 'installed before'
    Add-Content "$folder\release\ciut-windows-x64.zip" 'damaged'
    $message = ''
    try { Install } catch { $message = "$_" }
    Assert ($message -like 'The checksum of * is wrong*') "a damaged download gives: $message"
    Assert ((Get-Content $program) -eq 'installed before') 'a damaged download replaced the program'
    Write-Host 'All install tests passed'
} finally {
    if ($null -eq $pathBefore) { $environment.DeleteValue('Path', $false) } else { $environment.SetValue('Path', $pathBefore, 'ExpandString') }
    if ($running -and -not $running.HasExited) { $running.Kill(); $running.WaitForExit() }
    $server.Kill()
    $server.WaitForExit()
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
