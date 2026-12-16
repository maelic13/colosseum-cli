param(
    [Parameter(Mandatory = $true)][string]$Archive,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][ValidateSet("windows", "linux", "macos")][string]$Platform,
    [Parameter(Mandatory = $true)][string]$Architecture
)

$ErrorActionPreference = "Stop"
$archivePath = (Resolve-Path $Archive).Path
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) ("colosseum-cli-smoke-" + [guid]::NewGuid())
$unpack = Join-Path $scratch "unpack"
$work = Join-Path $scratch "work"
New-Item -ItemType Directory -Path $unpack, $work | Out-Null

try {
    if ($archivePath.EndsWith(".zip", [StringComparison]::OrdinalIgnoreCase)) {
        Expand-Archive -LiteralPath $archivePath -DestinationPath $unpack
    } elseif ($archivePath.EndsWith(".tar.gz", [StringComparison]::OrdinalIgnoreCase)) {
        & tar -xzf $archivePath -C $unpack
        if ($LASTEXITCODE -ne 0) { throw "tar failed with exit code $LASTEXITCODE" }
    } else {
        throw "unsupported CLI archive: $archivePath"
    }

    $expectedName = "colosseum-cli-$Version-$Platform-$Architecture"
    $root = Join-Path $unpack $expectedName
    if (-not (Test-Path -LiteralPath $root -PathType Container)) {
        throw "archive does not contain expected root directory $expectedName"
    }
    $topEntries = @(Get-ChildItem -LiteralPath $unpack)
    if ($topEntries.Count -ne 1 -or $topEntries[0].Name -ne $expectedName) {
        throw "archive must contain exactly one top-level directory"
    }

    $binaryName = if ($Platform -eq "windows") { "colosseum-cli.exe" } else { "colosseum-cli" }
    $binary = Join-Path $root $binaryName
    foreach ($required in @($binary, (Join-Path $root "LICENSE"), (Join-Path $root "README.md"), (Join-Path $root "CHANGELOG.md"), (Join-Path $root "docs/cli/README.md"), (Join-Path $root "docs/cli/quickstart.md"), (Join-Path $root "docs/cli/command-reference.md"))) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "required archive file is missing: $required"
        }
    }

    $rootPath = [System.IO.Path]::GetFullPath($root)
    $pathComparison = if ($Platform -eq "windows") {
        [StringComparison]::OrdinalIgnoreCase
    } else {
        [StringComparison]::Ordinal
    }
    foreach ($markdown in Get-ChildItem -LiteralPath $root -Filter "*.md" -File -Recurse) {
        $content = Get-Content -LiteralPath $markdown.FullName -Raw
        foreach ($match in [regex]::Matches($content, '\[[^\]]*\]\((?<target>[^)]+)\)')) {
            $target = $match.Groups["target"].Value.Trim()
            if ($target.StartsWith("<") -and $target.EndsWith(">")) {
                $target = $target.Substring(1, $target.Length - 2)
            }
            if (-not $target -or $target.StartsWith("#") -or $target -match '^[A-Za-z][A-Za-z0-9+.-]*:') {
                continue
            }
            $relative = ($target -split '#', 2)[0]
            if (-not $relative) { continue }
            $resolved = [System.IO.Path]::GetFullPath((Join-Path $markdown.DirectoryName $relative))
            $insideRoot = $resolved.Equals($rootPath, $pathComparison) -or
                $resolved.StartsWith($rootPath + [System.IO.Path]::DirectorySeparatorChar, $pathComparison)
            if (-not $insideRoot) {
                throw "packaged Markdown link escapes the archive: $($markdown.FullName) -> $target"
            }
            if (-not (Test-Path -LiteralPath $resolved)) {
                throw "packaged Markdown link is broken: $($markdown.FullName) -> $target"
            }
        }
    }

    # A command that plays games reports its progress on stderr, so only the
    # exit code says it failed; every other command must write none.
    function Invoke-Cli {
        param([string[]]$Arguments, [string]$Label, [switch]$Progress)
        $stderrPath = Join-Path $work "$Label.stderr"
        Push-Location $work
        try {
            $stdout = @(& $binary @Arguments 2> $stderrPath)
            $exitCode = $LASTEXITCODE
        } finally {
            Pop-Location
        }
        if ($exitCode -ne 0) {
            $diagnostics = if (Test-Path $stderrPath) { (Get-Content $stderrPath -Raw) ?? "" } else { "" }
            throw "$Label failed with exit code ${exitCode}: $diagnostics"
        }
        $diagnostics = if (Test-Path $stderrPath) { ((Get-Content $stderrPath -Raw) ?? "").Trim() } else { "" }
        if ($diagnostics -and -not $Progress) { throw "$Label wrote unexpected stderr: $diagnostics" }
        return ($stdout -join [Environment]::NewLine)
    }

    # The version, then the commit the archive was built from, and "dirty"
    # when its sources differed from that commit. A release is built on CI
    # from a checked-out commit, so there the commit must be present and
    # clean.
    $reported = (Invoke-Cli -Arguments @("--version") -Label "version").Trim()
    $versionPattern = "^colosseum-cli $([regex]::Escape($Version))( \(([0-9a-f]{40})(, dirty)?\))?$"
    $versionMatch = [regex]::Match($reported, $versionPattern)
    if (-not $versionMatch.Success) {
        throw "version mismatch: expected 'colosseum-cli $Version' and its commit, got '$reported'"
    }
    if ($env:GITHUB_ACTIONS -eq "true" -and (-not $versionMatch.Groups[2].Success -or $versionMatch.Groups[3].Success)) {
        throw "a CI build must name the clean commit it was built from, got '$reported'"
    }
    $help = Invoke-Cli -Arguments @("--help") -Label "help"
    if ($help -notmatch "A headless harness for inspecting, testing and comparing ordinary UCI chess-engine executables") {
        throw "help smoke did not contain the expected product description"
    }

    $selfTest = Invoke-Cli -Arguments @("--json", "self-test") -Label "self-test"
    $selfTestJson = $selfTest | ConvertFrom-Json
    if ($selfTestJson.type -ne "self-test") { throw "self-test stdout has the wrong JSON type" }

    $plan = Invoke-Cli -Arguments @(
        "--json", "stats", "plan", "fixed",
        "--objective", "difference",
        "--model", "normalized",
        "--effect-or-margin", "3",
        "--distribution", "0.05,0.15,0.6,0.15,0.05"
    ) -Label "json-workflow"
    $planJson = $plan | ConvertFrom-Json
    if ($planJson.type -ne "stats-fixed-plan") { throw "deterministic workflow stdout has the wrong JSON type" }

    # A short match with the archive's own executable as both engines: its
    # hidden deterministic stub plays four plies a game, so the games end
    # drawn at the move limit with no fault. It places, spawns and plays real
    # engine processes through the run directory, which self-test does not.
    $match = Invoke-Cli -Arguments @(
        "--json", "match", $binary, $binary,
        "--games", "2",
        "--a-engine-arg=__uci-stub", "--b-engine-arg=__uci-stub",
        "--max-moves", "2",
        "--dir", "match-run"
    ) -Label "match" -Progress
    $matchReport = ($match | ConvertFrom-Json).report
    if ($matchReport.status -ne "completed" -or $matchReport.games_completed -ne 2) {
        throw "match smoke did not complete its two games: $match"
    }
    foreach ($fault in @("engine_a", "engine_b", "infrastructure")) {
        if ($matchReport.faults.$fault -ne 0) { throw "match smoke recorded a fault ($fault): $match" }
    }
    if (-not (Test-Path -LiteralPath (Join-Path $work "match-run/games.pgn") -PathType Leaf)) {
        throw "match smoke wrote no games.pgn"
    }

    Write-Host "Exact archive smoke passed: $expectedName"
} finally {
    if (Test-Path -LiteralPath $scratch) {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }
}
