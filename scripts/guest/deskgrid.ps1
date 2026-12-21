# Runs in the VM over SSH, which is elevated but not on the desktop. Whatever has to be on the
# desktop is started through a scheduled task in the logged-on user's session.
# Arguments: ACTION [NAME [TIMEOUT]]. No param() block: winvm puts a line in front of the script.
$Action, $Name, $Timeout = $args
$ErrorActionPreference = 'Stop'
$dir = 'C:\deskgrid'
$stage = 'C:\deskgrid-stage'
$run = 'C:\deskgrid-run'

function Start-OnDesktop([string]$Task, [string]$Exe, [string]$Arguments, [string]$Level = 'Highest') {
    $a = @{ Execute = $Exe }
    if ($Arguments) { $a.Argument = $Arguments }
    $principal = New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType Interactive -RunLevel $Level
    # Priority 4 is normal; the default, 7, would run everything below normal.
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Priority 4 -ExecutionTimeLimit ([TimeSpan]::Zero)
    Register-ScheduledTask -TaskName $Task -Action (New-ScheduledTaskAction @a) -Principal $principal -Settings $settings -Force | Out-Null
    Start-ScheduledTask -TaskName $Task
}

function Wait-Until([scriptblock]$Condition, [double]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Condition)) {
        if ((Get-Date) -gt $deadline) { return $false }
        Start-Sleep -Milliseconds 100
    }
    $true
}

function Stop-Deskgrid {
    $procs = @(Get-Process deskgrid -ErrorAction SilentlyContinue)
    if (-not $procs) { return }
    try {
        $quit = [Threading.EventWaitHandle]::OpenExisting('Global\deskgrid-quit')
        [void]$quit.Set()
        # A new deskgrid would take it for a sign that one is still running.
        $quit.Dispose()
    } catch { }
    foreach ($p in $procs) {
        if ($p.WaitForExit(3000)) { continue }
        'deskgrid did not quit, killing it'
        $p | Stop-Process -Force
        [void]$p.WaitForExit(3000)
    }
    'deskgrid stopped'
}

function Start-Deskgrid {
    # It isn't in Program Files, so without --run it would ask whether to install it.
    Start-OnDesktop 'deskgrid-dev' "$dir\deskgrid.exe" '--run'
    if (-not (Wait-Until { Get-Process deskgrid -ErrorAction SilentlyContinue } 10)) {
        throw "deskgrid did not start: is 'dev' logged on to the desktop?"
    }
    Start-Sleep -Milliseconds 500
    $p = Get-Process deskgrid -ErrorAction SilentlyContinue
    if (-not $p) { throw 'deskgrid exited right after starting, see its log' }
    "deskgrid running, pid $($p.Id)"
}

function Restart-Explorer {
    $old = @(Get-Process explorer -ErrorAction SilentlyContinue)
    $old | Stop-Process -Force
    $old | ForEach-Object { [void]$_.WaitForExit(5000) }
    # Windows normally starts it again by itself.
    if (-not (Wait-Until { Get-Process explorer -ErrorAction SilentlyContinue } 5)) {
        Start-OnDesktop 'deskgrid-explorer' 'C:\Windows\explorer.exe' '' 'Limited'
        if (-not (Wait-Until { Get-Process explorer -ErrorAction SilentlyContinue } 10)) { throw 'Explorer did not come back' }
    }
    'Explorer restarted'
}

function Install-Stage {
    New-Item -ItemType Directory -Force $dir | Out-Null
    # The exe carries the DLL and replaces it in Explorer by itself.
    Remove-Item "$dir\*.stale", "$dir\deskgrid_tap.dll" -Force -ErrorAction SilentlyContinue
    Copy-Item "$stage\*" $dir -Force
}

switch ($Action) {
    'deploy' { Stop-Deskgrid; Install-Stage; Start-Deskgrid }
    'start' { Stop-Deskgrid; Start-Deskgrid }
    'stop' { Stop-Deskgrid }
    'restart-explorer' { Restart-Explorer }
    'kill-run' {
        $id = Get-Content "$run\$Name.pid" -ErrorAction SilentlyContinue
        # The ID may have been reused since, so check the name too.
        if ($id) { Get-Process -Id $id -ErrorAction SilentlyContinue | Where-Object Name -eq $Name | Stop-Process -Force }
        Remove-Item "$run\$Name.*" -Exclude '*.exe', '*.pdb' -ErrorAction SilentlyContinue
    }
    'run' {
        # Executed on the desktop; the files are how it reports back.
        $inner = @"
try {
    `$job = Get-Content '$run\$Name.json' -Raw -Encoding UTF8 | ConvertFrom-Json
    `$a = @{ FilePath = `$job.exe; WorkingDirectory = '$run' }
    if (`$job.args) { `$a.ArgumentList = `$job.args }
    `$p = Start-Process @a -NoNewWindow -PassThru -RedirectStandardOutput '$run\$Name.out' -RedirectStandardError '$run\$Name.err'
    `$null = `$p.Handle  # without this ExitCode stays empty
    `$p.Id | Set-Content '$run\$Name.pid'
    `$p.WaitForExit()
    `$p.ExitCode | Set-Content '$run\$Name.exit'
} catch {
    "`$_" | Set-Content '$run\$Name.fail'
}
"@
        Set-Content "$run\$Name.ps1" $inner -Encoding UTF8
        # A headless console: no window appears, so the run doesn't disturb focus on the desktop.
        Start-OnDesktop 'deskgrid-run' 'conhost.exe' "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File $run\$Name.ps1"
        $done = Wait-Until { (Test-Path "$run\$Name.exit") -or (Test-Path "$run\$Name.fail") } $Timeout
        Start-Sleep -Milliseconds 100
        if (Test-Path "$run\$Name.fail") { throw (Get-Content "$run\$Name.fail" -Raw) }
        foreach ($s in 'out', 'err') {
            if (Test-Path "$run\$Name.$s") { Get-Content "$run\$Name.$s" -Encoding UTF8 }
        }
        if (-not $done) { "still running after $Timeout s; output: $run\$Name.out, .err"; exit 124 }
        exit [int](Get-Content "$run\$Name.exit")
    }
    default { throw "unknown action $Action" }
}
