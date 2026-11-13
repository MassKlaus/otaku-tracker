# Generates assets/sources.json from the two source catalogs the tracker follows:
#
#   Kotatsu  (KotatsuApp/kotatsu-parsers)  - every parser declares itself with
#                                            @MangaSourceParser("NAME", "Title", …) and its base domain
#                                            with ConfigKey.Domain("…").
#   Aniyomi  (aniyomiorg/aniyomi-extensions, `repo` branch index.min.json) - extension entries with a
#                                            `sources` array of names and baseUrl.
#
# Both upstream repos are archived, so this pins nothing; rerun it if a fork takes over.
#   pwsh -File scripts/gen-sources.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'otaku-sources'
New-Item -ItemType Directory -Force $tmp | Out-Null

# --- Kotatsu ---------------------------------------------------------------------------------------
$tgz = Join-Path $tmp 'kotatsu-parsers.tar.gz'
Invoke-WebRequest 'https://codeload.github.com/KotatsuApp/kotatsu-parsers/tar.gz/refs/heads/master' -OutFile $tgz
$src = Join-Path $tmp 'kotatsu'
if (Test-Path $src) { Remove-Item -Recurse -Force $src }
New-Item -ItemType Directory -Force $src | Out-Null
tar -xzf $tgz -C $src
$parsers = Join-Path $src 'kotatsu-parsers-master'

$ann = [regex]'@MangaSourceParser\(\s*"([A-Z0-9_]+)"\s*,\s*"([^"]+)"([^)]*)\)'
$localeNamed = [regex]'locale\s*=\s*"([^"]*)"'
$localePositional = [regex]'"([a-z]{2,3}(?:-[a-z]{2,4})?)"'
$typeNamed = [regex]'ContentType\.([A-Z_]+)'
$domain = [regex]'ConfigKey\.Domain\(\s*"([^"]+)"' 
$ctor = [regex]'MangaParserSource\.[A-Z0-9_]+\s*,\s*"([^"]+)"'

$sites = @()
foreach ($file in Get-ChildItem $parsers -Recurse -Filter *.kt) {
    $text = Get-Content $file.FullName -Raw
    if ($text -notmatch '@MangaSourceParser') { continue }
    if ($text -match '@Broken') { continue }
    foreach ($m in $ann.Matches($text)) {
        $tail = $m.Groups[3].Value
        $locale = ''
        if ($localeNamed.Match($tail).Success) { $locale = $localeNamed.Match($tail).Groups[1].Value }
        elseif ($localePositional.Match($tail).Success) { $locale = $localePositional.Match($tail).Groups[1].Value }

        $kind = 'manga'
        if ($typeNamed.Match($tail).Success) {
            $kind = $typeNamed.Match($tail).Groups[1].Value.ToLowerInvariant().Replace('_', '-')
        }
        if ($kind -eq 'hentai') { continue } # keep the catalog usable at a glance

        $hostName = ''
        if ($domain.Match($text).Success) { $hostName = $domain.Match($text).Groups[1].Value }
        elseif ($ctor.Match($text).Success) { $hostName = $ctor.Match($text).Groups[1].Value }
        if ($hostName -notmatch '\.') { $hostName = '' } else { $hostName = $hostName.ToLowerInvariant() }

        $sites += [ordered]@{
            name   = $m.Groups[1].Value
            title  = $m.Groups[2].Value
            locale = $locale
            kind   = $kind
            domain = $hostName
            family = 'kotatsu'
        }
    }
}

# --- Aniyomi ---------------------------------------------------------------------------------------
$index = Invoke-RestMethod 'https://raw.githubusercontent.com/aniyomiorg/aniyomi-extensions/repo/index.min.json'
foreach ($ext in $index) {
    foreach ($s in $ext.sources) {
        $hostName = ''
        if ($s.baseUrl) { try { $hostName = ([uri]$s.baseUrl).Host } catch { } }
        $sites += [ordered]@{
            name   = "ANIYOMI_$($s.id)"
            title  = $s.name
            locale = if ($s.lang) { $s.lang } else { '' }
            kind   = 'anime'
            domain = $hostName
            family = 'aniyomi'
        }
    }
}

$sites = $sites | Sort-Object -Property @{ Expression = { $_.title.ToLowerInvariant() } }
$out = Join-Path $root 'assets\sources.json'
New-Item -ItemType Directory -Force (Split-Path $out) | Out-Null
$json = ConvertTo-Json -InputObject @($sites) -Depth 5
[IO.File]::WriteAllText($out, $json, [Text.UTF8Encoding]::new($false))

"$($sites.Count) sources -> $out"
$sites | Group-Object { $_.kind } | ForEach-Object { "  $($_.Name): $($_.Count)" }
