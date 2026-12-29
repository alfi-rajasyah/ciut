# Install or update Ciut on Windows, in PowerShell:
#
#   irm https://github.com/alfi-rajasyah/ciut/releases/latest/download/install.ps1 | iex
#
# Settings, as environment variables:
#   CIUT_VERSION         a version such as 1.0.0, instead of the latest one
#   CIUT_INSTALL_DIR     the folder for the program, instead of %LOCALAPPDATA%\Programs\ciut
#   CIUT_NO_MODIFY_PATH  set to 1 to leave PATH as it is

# `iex` runs this in the session of the user, so a function keeps the settings
# below out of that session, and `throw` does not close the window.
function Install-Ciut {
    $ErrorActionPreference = 'Stop'
    # The progress bar makes downloads in Windows PowerShell very slow.
    $ProgressPreference = 'SilentlyContinue'
    # Windows PowerShell on Windows 10 can start without TLS 1.2.
    [Net.ServicePointManager]::SecurityProtocol =
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repository = 'https://github.com/alfi-rajasyah/ciut'
    if ($env:CIUT_DOWNLOAD_URL) {
        # For tests with a local server.
        $url = $env:CIUT_DOWNLOAD_URL
    } elseif ($env:CIUT_VERSION) {
        $url = "$repository/releases/download/v$($env:CIUT_VERSION -replace '^v')"
    } else {
        $url = "$repository/releases/latest/download"
    }
    $folder = $env:CIUT_INSTALL_DIR
    if (-not $folder) { $folder = Join-Path $env:LOCALAPPDATA 'Programs\ciut' }
    $folder = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($folder)

    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'Ciut needs a 64-bit version of Windows.'
    }
    # 17763 is Windows 10 1809. Windows on ARM runs the x64 package from Windows 11.
    $minimum = 17763
    if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') {
        $minimum = 22000
    }
    if ([Environment]::OSVersion.Version.Build -lt $minimum) {
        throw 'Ciut needs Windows 10 version 1809 or later, or Windows 11 on ARM.'
    }

    $name = 'ciut-windows-x64'
    $temporary = Join-Path ([IO.Path]::GetTempPath()) "ciut-install-$([Guid]::NewGuid())"
    New-Item -ItemType Directory $temporary | Out-Null
    try {
        Write-Host "Downloading $name..."
        $zip = Join-Path $temporary "$name.zip"
        $sums = Join-Path $temporary 'SHA256SUMS'
        Invoke-WebRequest "$url/$name.zip" -OutFile $zip -UseBasicParsing
        Invoke-WebRequest "$url/SHA256SUMS" -OutFile $sums -UseBasicParsing
        $expected = Get-Content $sums | ForEach-Object {
            $sum, $file = $_ -split '\s+', 2
            if ($file -eq "$name.zip") { $sum }
        }
        if (-not $expected) {
            throw "The release has no checksum for $name.zip. Nothing was installed."
        }
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) {
            throw "The checksum of $name.zip is wrong. Nothing was installed. Try again later."
        }

        Expand-Archive $zip $temporary
        $new = Join-Path $temporary "$name\ciut.exe"
        $version = & $new --version
        if ($LASTEXITCODE -ne 0) {
            throw 'Ciut does not start on this system. Nothing was installed.'
        }

        New-Item -ItemType Directory $folder -Force | Out-Null
        $program = Join-Path $folder 'ciut.exe'
        Get-ChildItem $folder -Filter 'ciut-old-*.exe' | Remove-Item -Force -ErrorAction SilentlyContinue
        $old = $null
        if (Test-Path $program) {
            # Windows can rename a program that is running, but cannot replace it.
            $old = Join-Path $folder "ciut-old-$([Guid]::NewGuid()).exe"
            Move-Item $program $old
        }
        try {
            Copy-Item $new $program
        } catch {
            if ($old) { Move-Item $old $program -Force }
            throw
        }
        if ($old) { Remove-Item $old -Force -ErrorAction SilentlyContinue }
        Write-Host "Installed $version in $folder"
    } finally {
        Remove-Item $temporary -Recurse -Force -ErrorAction SilentlyContinue
    }

    if (($env:Path -split ';') -contains $folder) {
        Write-Host 'Run: ciut'
        return
    }
    if ($env:CIUT_NO_MODIFY_PATH -eq '1') {
        Write-Host "Add $folder to your PATH to run: ciut"
        return
    }
    # The registry keeps references such as %USERPROFILE% in PATH, which
    # [Environment]::GetEnvironmentVariable would replace.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (($path -split ';') -notcontains $folder) {
            $path = (@($path.TrimEnd(';'), $folder) | Where-Object { $_ }) -join ';'
            $key.SetValue('Path', $path, 'ExpandString')
            # Tells other programs, such as Explorer, that the variables changed.
            [Environment]::SetEnvironmentVariable('CIUT_INSTALLER', $null, 'User')
            Write-Host "Added $folder to your PATH"
        }
    } finally {
        $key.Close()
    }
    $env:Path = "$env:Path;$folder"
    Write-Host 'Run: ciut'
}

Install-Ciut
