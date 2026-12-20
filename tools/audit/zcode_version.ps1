# Which ZCode is installed - the first line of a compatibility audit.
# Prints file and product version of every executable in the install directory.
# usage: powershell -File tools/audit/zcode_version.ps1 [-Root DIR]
param([string]$Root = "$env:LOCALAPPDATA\Programs\ZCode")
if (-not (Test-Path $Root)) { "not found: $Root"; exit 1 }
Get-ChildItem -Path $Root -Filter *.exe | ForEach-Object {
    '{0,-22} File={1,-18} Product={2,-18} Modified={3}' -f $_.Name, $_.VersionInfo.FileVersion, $_.VersionInfo.ProductVersion, $_.LastWriteTime.ToString('yyyy-MM-dd')
}
