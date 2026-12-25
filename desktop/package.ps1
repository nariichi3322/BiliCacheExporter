#requires -Version 7
# Builds and verifies the Tauri portable package into a new dist-desktop/<stamp> folder (never reuses one).
# Usage: .\desktop\package.ps1 -FFmpeg 'D:\...\ffmpeg.exe' [-WithDownload]
param(
    [Parameter(Mandatory = $true)][string]$FFmpeg,
    [switch]$WithDownload
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$desktop = $PSScriptRoot
$repo = Split-Path $desktop
. (Join-Path $desktop 'package-shape.ps1')
$FFmpeg = (Resolve-Path -LiteralPath $FFmpeg).Path
if (!(Test-Path -LiteralPath (Join-Path (Split-Path $FFmpeg) 'ffprobe.exe'))) { throw 'ffprobe.exe must be beside ffmpeg.exe.' }
$env:Path = (Join-Path $env:USERPROFILE '.cargo\bin') + ';' + $env:Path
function Invoke-Checked([string]$File, [string[]]$Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File failed ($LASTEXITCODE): $Arguments" }
}

Push-Location $desktop
try {
    & (Join-Path $desktop 'check.ps1') -FFmpeg $FFmpeg
    Invoke-Checked 'npx' @('tauri', 'build')
    Push-Location 'src-tauri'
    try { Invoke-Checked 'cargo' @('build', '--release', '--example', 'fake_adb') } finally { Pop-Location }
    $fakeAdb = Join-Path $desktop 'src-tauri\target\release\examples\fake_adb.exe'

    $commit = (& git -C $repo rev-parse HEAD).Trim()
    $dirty = [bool](& git -C $repo status --porcelain)
    $stamp = ([DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8))).ToString('yyyyMMdd-HHmmss') + '-' + [Guid]::NewGuid().ToString('N').Substring(0, 8)
    $run = Join-Path $repo "dist-desktop\$stamp"
    if (Test-Path -LiteralPath $run) { throw 'Refusing to reuse an artifact directory.' }
    $package = Join-Path $run 'BiliCacheExporter-win-x64'
    $evidence = Join-Path $run 'evidence'
    New-Item -ItemType Directory -Path $evidence -Force | Out-Null
    $version = New-Package $desktop $package $commit

    # Startup to operable window (UI mounted and shown), three fresh runs; excludes connect/scan.
    $startup = @()
    foreach ($i in 1..3) {
        $probeDir = Join-Path $run "startup-$i"
        New-Item -ItemType Directory -Path $probeDir | Out-Null
        Copy-Item -LiteralPath (Join-Path $package 'BiliCacheExporter.exe') -Destination $probeDir
        $out = Join-Path $probeDir 'startup-ms.txt'
        $p = Start-Process (Join-Path $probeDir 'BiliCacheExporter.exe') -ArgumentList '--measure-startup', "`"$out`"" -PassThru -WorkingDirectory $probeDir
        if (!$p.WaitForExit(60000)) { $p.Kill(); throw 'Startup measurement timed out.' }
        $startup += [double](Get-Content -LiteralPath $out)
        Remove-Item -LiteralPath $probeDir -Recurse -Force
    }
    $median = ($startup | Sort-Object)[1]

    # Idle memory: the app process and its WebView2 descendants after 8 s without any action.
    $idleDir = Join-Path $run 'idle'
    New-Item -ItemType Directory -Path $idleDir | Out-Null
    Copy-Item -LiteralPath (Join-Path $package 'BiliCacheExporter.exe') -Destination $idleDir
    $p = Start-Process (Join-Path $idleDir 'BiliCacheExporter.exe') -PassThru -WorkingDirectory $idleDir
    Start-Sleep -Seconds 8
    $all = @(Get-CimInstance Win32_Process)
    $tree = @($p.Id); $added = $true
    while ($added) { $added = $false; foreach ($proc in $all) { if ($tree -contains $proc.ParentProcessId -and $tree -notcontains $proc.ProcessId) { $tree += $proc.ProcessId; $added = $true } } }
    $procs = @(Get-Process -Id $tree -ErrorAction SilentlyContinue)
    $appWs = (Get-Process -Id $p.Id).WorkingSet64
    $treeWs = ($procs | Measure-Object WorkingSet64 -Sum).Sum
    $treePrivate = ($procs | Measure-Object PrivateMemorySize64 -Sum).Sum
    $p.Kill(); $p.WaitForExit()
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $idleDir -Recurse -Force

    # Missing WebView2 (simulated by pointing the loader at an empty runtime folder).
    $wvDir = Join-Path $run 'no-webview2'
    New-Item -ItemType Directory -Path (Join-Path $wvDir 'empty-runtime') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $package 'BiliCacheExporter.exe') -Destination $wvDir
    $env:WEBVIEW2_BROWSER_EXECUTABLE_FOLDER = Join-Path $wvDir 'empty-runtime'
    try { $p = Start-Process (Join-Path $wvDir 'BiliCacheExporter.exe') -PassThru -WorkingDirectory $wvDir } finally { Remove-Item Env:\WEBVIEW2_BROWSER_EXECUTABLE_FOLDER }
    Start-Sleep -Seconds 3; $p.Refresh()
    $wvTitle = $p.MainWindowTitle
    $wvChildren = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($p.Id)").Count
    # Answer 「否」: the app must exit (code 2) without writing anything.
    Add-Type 'using System; using System.Runtime.InteropServices; public static class Dlg { [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l); }'
    [Dlg]::SendMessage($p.MainWindowHandle, 0x0111, [IntPtr]7, [IntPtr]::Zero) | Out-Null  # WM_COMMAND, IDNO
    if (!$p.WaitForExit(10000)) { $p.Kill(); $p.WaitForExit(); throw 'WebView2 guidance did not close on 否.' }
    $wvExit = $p.ExitCode
    $wvWrote = @(Get-ChildItem -LiteralPath $wvDir -Name | Where-Object { $_ -notin @('BiliCacheExporter.exe', 'empty-runtime') })
    if ($wvTitle -ne '需要安裝 WebView2' -or $wvChildren -ne 0 -or $wvWrote.Count -ne 0 -or $wvExit -ne 2) { throw "WebView2 guidance check failed: '$wvTitle' children=$wvChildren wrote=$wvWrote exit=$wvExit" }
    Remove-Item -LiteralPath $wvDir -Recurse -Force

    # Fake update release for the e2e, packed by the same Complete-Package as real releases so the updater's asset
    # names and zip layout are checked against it. Its EXE is this build plus marker bytes (still runnable).
    $updateRelease = Join-Path $run 'update-release'
    $updatePackage = Join-Path $updateRelease 'BiliCacheExporter-win-x64'
    New-Item -ItemType Directory -Path $updatePackage | Out-Null
    $marked = [IO.File]::ReadAllBytes((Join-Path $package 'BiliCacheExporter.exe')) + [Text.Encoding]::ASCII.GetBytes("`nBILI-E2E-UPDATE-MARKER`n")
    [IO.File]::WriteAllBytes((Join-Path $updatePackage 'BiliCacheExporter.exe'), $marked)
    $null = Complete-Package $updatePackage $commit $dirty $version
    $updateZip = Join-Path $updateRelease 'BiliCacheExporter-win-x64.zip'
    $testKey = Join-Path $desktop 'e2e\update-test-key\test-only.key'
    $testPassword = (Get-Content -LiteralPath (Join-Path $desktop 'e2e\update-test-key\password.txt') -Raw).Trim()
    Invoke-Checked 'npx' @('tauri', 'signer', 'sign', '-f', $testKey, '-p', $testPassword, '--app-version', '99.0.0', $updateZip)
    if (!(Test-Path -LiteralPath "$updateZip.sig")) { throw 'Test update signature was not generated.' }

    # Integrated flows on the packaged EXE: fake phone + real FFmpeg/FFprobe.
    $e2e = Join-Path $run 'e2e'
    $e2eArgs = @((Join-Path $desktop 'e2e\package-e2e.mjs'), (Join-Path $package 'BiliCacheExporter.exe'), $fakeAdb, $FFmpeg, $e2e, '--update-release', $updateRelease)
    if ($WithDownload) { $e2eArgs += '--with-download' }
    Invoke-Checked 'node' $e2eArgs
    Copy-Item -Path (Join-Path $e2e 'evidence\*') -Destination $evidence
    Remove-Item -LiteralPath $e2e, $updateRelease -Recurse -Force
    $e2eResults = Get-Content -LiteralPath (Join-Path $evidence 'e2e-results.json') -Raw | ConvertFrom-Json

    $exe = Get-Item -LiteralPath (Join-Path $package 'BiliCacheExporter.exe')
    $zip = Complete-Package $package $commit $dirty $version
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    $packageBytes = (Get-ChildItem -LiteralPath $package -File -Recurse | Measure-Object Length -Sum).Sum
    $mib = { param($b) [Math]::Round($b / 1MB, 1) }
    $report = @(
        '# 新版可攜包驗證紀錄（本機包／假手機／環境測試）', '',
        ('時間：' + [DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8)).ToString('yyyy-MM-dd HH:mm:ss zzz')),
        "版本：$version", '',
        "- 包內容：$((Get-ChildItem -LiteralPath $package -File -Recurse -Name) -join '、')。唯一 EXE，無框架 DLL；不含 ADB／FFmpeg。",
        "- EXE $($exe.Length) bytes（$(& $mib $exe.Length) MiB）；解壓 $packageBytes bytes；ZIP $((Get-Item $zip).Length) bytes；SHA-256 $hash。",
        '- 工具下載（固定版本，按需）：ADB r37.0.1 8,044,989 bytes；FFmpeg 9.0.1 essentials 111,253,802 bytes。落地 tools 資料夾約 215,396,052 bytes（2026-10-26 實測）。',
        "- 啟動到視窗可操作（UI 掛載並顯示，不含連線／掃描），三次新資料夾：$(($startup | ForEach-Object { [Math]::Round($_) }) -join '、') ms；中位數 $([Math]::Round($median)) ms。",
        "- 閒置 8 秒、未連線：應用程序 Working Set $(& $mib $appWs) MiB；含 WebView2 子程序共 $($procs.Count) 個程序，Working Set 合計 $(& $mib $treeWs) MiB、Private 合計 $(& $mib $treePrivate) MiB。WebView2 子程序共享系統元件，合計值會重複計算共享頁面。",
        "- WebView2 缺少（以空的 WEBVIEW2_BROWSER_EXECUTABLE_FOLDER 模擬）：顯示原生「需要安裝 WebView2」對話框，未啟動 WebView 子程序；按「否」以代碼 2 結束且未寫入任何檔案（「是」只開啟 Microsoft 官方頁，未自動化點擊）。不是乾淨虛擬機上的實測。",
        "- 正式包整合流程：$(@($e2eResults.results | Where-Object ok).Count)/$(@($e2eResults.results).Count) PASS（假手機＋真實 FFmpeg/FFprobe，DPR $($e2eResults.devicePixelRatio)）。截圖在 evidence/。",
        '- 程式內更新：本機假 GitHub（BILI_UPDATE_SOURCE 指向 127.0.0.1）提供 99.0.0，由與正式發版相同的 Complete-Package 打包，內容是本次 EXE 加上標記位元組；驗證提示、下載、SHA-256、替換、重新啟動、.old 清理與 settings.json／tools 不變（含在上一行的整合流程結果）。新舊 EXE 版本號相同，未驗證跨版本號的實際升級。',
        $(if ($WithDownload) { '- 本次包含正式包內的真實 ADB 下載、SHA-256 核對與啟用。' } else { '- 本次未在正式包內執行真實下載（加 -WithDownload 才會）。' }),
        '- 未驗證：真手機、實際播放、封面外觀與檔案總管縮圖（工作票 09，由使用者確認）。'
    )
    $report | Set-Content -LiteralPath (Join-Path $run 'VERIFICATION.md') -Encoding UTF8
    Write-Output "Package verified: $run"
}
finally { Pop-Location }
