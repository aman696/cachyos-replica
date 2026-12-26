# Kestrel Windows System Tray launcher (zero external dependencies, single-instance)
# Left-click or double-click opens Kestrel GUI. Right-click shows menu.
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$createdNew = $false
$mutex = New-Object System.Threading.Mutex($true, 'Local\KestrelTraySingleton', [ref]$createdNew)
if (-not $createdNew) {
    exit 0
}

$binDir = $PSScriptRoot
if (-not $env:XDG_DATA_HOME) { $env:XDG_DATA_HOME = 'F:\AI\kestrel-data' }
$kestrelCmd = Join-Path $binDir 'kestrel.cmd'
$kestrelExe = Join-Path (Split-Path $binDir -Parent) 'tui\target\release\kestrel.exe'
$iconPath = Join-Path $binDir 'kestrel.ico'
$script:lastLaunch = [DateTime]::MinValue

function Start-KestrelTerminal([string]$arguments) {
    $cmdLine = if ([string]::IsNullOrWhiteSpace($arguments)) {
        "/k `"`"$kestrelCmd`"`""
    } else {
        "/k `"`"$kestrelCmd`" $arguments`""
    }
    Start-Process -FilePath 'cmd.exe' -ArgumentList $cmdLine -WorkingDirectory $env:USERPROFILE
}

function Start-KestrelGui([string]$modeArgs) {
    if (([DateTime]::UtcNow - $script:lastLaunch).TotalSeconds -lt 2) { return }
    $script:lastLaunch = [DateTime]::UtcNow
    if (-not (Test-Path $kestrelExe)) {
        [System.Windows.Forms.MessageBox]::Show(
            "kestrel.exe not found at:`n$kestrelExe",
            'Kestrel',
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Error
        ) | Out-Null
        return
    }
    $args = if ([string]::IsNullOrWhiteSpace($modeArgs)) { 'gui' } else { "$modeArgs gui" }
    Start-Process -FilePath $kestrelExe -ArgumentList $args -WorkingDirectory $env:USERPROFILE -WindowStyle Hidden
}

function Stop-KestrelEngine {
    if (Test-Path $kestrelExe) {
        Start-Process -FilePath $kestrelExe -ArgumentList 'stop' -WorkingDirectory $env:USERPROFILE -WindowStyle Hidden -Wait
    }
    $tray.ShowBalloonTip(2000, 'Kestrel', 'Stop signal sent to Qwen engine.', [System.Windows.Forms.ToolTipIcon]::Info)
}

function Build-FallbackIcon {
    $bmp = New-Object System.Drawing.Bitmap 32, 32
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.Clear([System.Drawing.Color]::Transparent)
    $bgBrush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 24, 28, 38))
    $accentBrush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 96, 165, 250))
    $g.FillEllipse($bgBrush, 1, 1, 30, 30)
    $pen = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(255, 96, 165, 250)), 2
    $g.DrawEllipse($pen, 1, 1, 30, 30)
    $font = New-Object System.Drawing.Font('Segoe UI', 16, [System.Drawing.FontStyle]::Bold)
    $sf = New-Object System.Drawing.StringFormat
    $sf.Alignment = [System.Drawing.StringAlignment]::Center
    $sf.LineAlignment = [System.Drawing.StringAlignment]::Center
    $g.DrawString('K', $font, $accentBrush, (New-Object System.Drawing.RectangleF(0, 1, 32, 32)), $sf)
    $g.Dispose(); $bgBrush.Dispose(); $accentBrush.Dispose(); $pen.Dispose(); $font.Dispose(); $sf.Dispose()
    return [System.Drawing.Icon]::FromHandle($bmp.GetHicon())
}

$tray = New-Object System.Windows.Forms.NotifyIcon
$tray.Text = 'Kestrel (Local Qwen)'
$tray.Icon = if (Test-Path $iconPath) {
    New-Object System.Drawing.Icon($iconPath)
} else {
    Build-FallbackIcon
}

$menu = New-Object System.Windows.Forms.ContextMenuStrip

$itemGui = $menu.Items.Add('Open Kestrel (Browser)')
$itemGui.Font = New-Object System.Drawing.Font($itemGui.Font, [System.Drawing.FontStyle]::Bold)
$itemGui.Add_Click({ Start-KestrelGui '' })

$itemTui = $menu.Items.Add('Open Kestrel (Terminal)')
$itemTui.Add_Click({ Start-KestrelTerminal '' })

$itemAbl = $menu.Items.Add('Open Kestrel Abliterated (Browser)')
$itemAbl.Add_Click({ Start-KestrelGui 'abl' })

$menu.Items.Add('-') | Out-Null

$itemEngine = $menu.Items.Add('Start Engine Only')
$itemEngine.Add_Click({ Start-KestrelTerminal 'engine' })

$itemStop = $menu.Items.Add('Stop Engine')
$itemStop.Add_Click({ Stop-KestrelEngine })

$itemSetup = $menu.Items.Add('Setup Check')
$itemSetup.Add_Click({ Start-KestrelTerminal 'setup --check' })

$itemFolder = $menu.Items.Add('Open Kestrel Folder')
$itemFolder.Add_Click({ Start-Process 'explorer.exe' -ArgumentList (Split-Path $binDir -Parent) })

$menu.Items.Add('-') | Out-Null

$itemExit = $menu.Items.Add('Quit Tray')
$itemExit.Add_Click({
    $tray.Visible = $false
    $tray.Dispose()
    [System.Windows.Forms.Application]::Exit()
})

$tray.ContextMenuStrip = $menu
$tray.Add_MouseClick({
    param($s, $e)
    if ($e.Button -eq [System.Windows.Forms.MouseButtons]::Left) {
        Start-KestrelGui ''
    }
})

$tray.Visible = $true
$tray.ShowBalloonTip(2000, 'Kestrel', 'Kestrel is ready in the system tray. Click to open.', [System.Windows.Forms.ToolTipIcon]::Info)

try {
    [System.Windows.Forms.Application]::Run()
} finally {
    $tray.Visible = $false
    $tray.Dispose()
    $mutex.ReleaseMutex()
    $mutex.Dispose()
}
