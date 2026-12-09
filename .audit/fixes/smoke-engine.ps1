# PadLend 引擎无头冒烟测试：不碰真实配置、不装钩子、不进真实 adb。
# 用法：pwsh -File .audit/fixes/smoke-engine.ps1 -Engine C:\path\padlend-core.exe
param(
    [Parameter(Mandatory=$true)][string]$Engine,
    [int]$TimeoutSec = 25
)
$ErrorActionPreference = "Stop"
$tmp = Join-Path $env:TEMP ("padlend-smoke-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$cfg = Join-Path $tmp "config.yaml"
Set-Content -Path $cfg -Value "{}" -Encoding utf8
$stdout = Join-Path $tmp "out.ndjson"
$stderr = Join-Path $tmp "err.txt"
$in = Join-Path $tmp "in.ndjson"

$r1 = [pscustomobject]@{ id = 1; method = "app.bootstrap"; params = [pscustomobject]@{} } | ConvertTo-Json -Compress -Depth 5
# 2.8.0 删了 config.get/engine.state/engine.metrics 三个死 RPC，冒烟只测 bootstrap + 关停。
$r2 = [pscustomobject]@{ id = 2; method = "app.shutdown"; params = [pscustomobject]@{} } | ConvertTo-Json -Compress -Depth 5
[IO.File]::WriteAllText($in, (($r1, $r2) -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

$argList = @("--serve", "--no-hooks", "--simulate", "--config", $cfg)
$p = Start-Process -FilePath $Engine -ArgumentList $argList -RedirectStandardInput $in -RedirectStandardOutput $stdout -RedirectStandardError $stderr -NoNewWindow -PassThru

$deadline = (Get-Date).AddSeconds($TimeoutSec)
while ((Get-Date) -lt $deadline) {
    if ((Test-Path $stdout) -and ((Get-Content $stdout -Raw -ErrorAction SilentlyContinue) -match '"id":1')) { break }
    if ($p.HasExited) { break }
    Start-Sleep -Milliseconds 200
}
if (-not $p.HasExited) {
    if (-not $p.WaitForExit(5000)) { $p.Kill(); Write-Host "[smoke] 进程未在 5s 内退出，已强制结束" }
}

Write-Host "=== stdout ==="
if (Test-Path $stdout) { Get-Content $stdout }
Write-Host "=== stderr (tail) ==="
if (Test-Path $stderr) { Get-Content $stderr -Tail 20 }

$out = if (Test-Path $stdout) { Get-Content $stdout -Raw } else { "" }
$ok = ($out -match '"id":1') -and ($out -match '"ok":true') -and ($out -match '"version"') -and ($p.HasExited)
if (-not $ok) { Write-Host "[smoke] FAIL"; exit 1 }
Write-Host "[smoke] PASS"
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue