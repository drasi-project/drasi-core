#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Run TLC model checking and TLA+ trace validation locally.
.DESCRIPTION
    Automatically uses local `java` if available, or falls back to Docker
    (`eclipse-temurin:21-jre-alpine`). Downloads and SHA-256 verifies pinned
    `tla2tools.jar` and `CommunityModules-deps.jar` into `specs/tla/.cache/`.

    Examples:
      .\specs\tla\run-tlc.ps1                                   # Model check all specs
      .\specs\tla\run-tlc.ps1 -Spec DurabilityProtocolStrict    # Model check one spec
      .\specs\tla\run-tlc.ps1 -ValidateRustTraces               # Run Rust tests -> emit traces -> TLC validate
      .\specs\tla\run-tlc.ps1 -TraceFile path\to\trace.ndjson   # Validate a specific NDJSON trace
#>
param(
    [string]$Spec = "all",
    [string]$TraceFile = "",
    [switch]$ValidateRustTraces,
    [switch]$UseDocker
)

$ErrorActionPreference = "Stop"

$TlaVersion = "v1.8.0"
$TlaUrl     = "https://github.com/tlaplus/tlaplus/releases/download/$TlaVersion/tla2tools.jar"
$TlaSha256  = "28DB9AEFB82351B746C3D87CFAB58A9C82AE704EBCC9EE7544B79E68462D6F1B"

$CmVersion  = "202612012002"
$CmUrl      = "https://github.com/tlaplus/CommunityModules/releases/download/$CmVersion/CommunityModules-deps-$CmVersion.jar"
$CmSha256   = "8271A0F6AEBA89B4491C597A19DDF9C08E38405455D767AF622D887892F4D71D"

$ScriptDir  = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot   = (Resolve-Path (Join-Path $ScriptDir "..\..")).Path -replace '^\\\\\?\\', ''
$CacheDir   = Join-Path $ScriptDir ".cache"
$TlaJar     = Join-Path $CacheDir "tla2tools-$TlaVersion.jar"
$CmJar      = Join-Path $CacheDir "CommunityModules-deps-$CmVersion.jar"

function Ensure-PinnedJar {
    param([string]$Url, [string]$Path, [string]$ExpectedSha256, [string]$Label)
    if (-not (Test-Path $CacheDir)) {
        New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null
    }
    if (-not (Test-Path $Path)) {
        Write-Host "Downloading $Label..."
        Invoke-WebRequest -Uri $Url -OutFile $Path
    }
    $ActualHash = (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToUpperInvariant()
    if ($ActualHash -ne $ExpectedSha256) {
        Remove-Item -Force $Path
        throw "SHA-256 mismatch for $Label! Expected $ExpectedSha256, got $ActualHash"
    }
}

Ensure-PinnedJar -Url $TlaUrl -Path $TlaJar -ExpectedSha256 $TlaSha256 -Label "tla2tools.jar ($TlaVersion)"
Ensure-PinnedJar -Url $CmUrl  -Path $CmJar  -ExpectedSha256 $CmSha256  -Label "CommunityModules-deps.jar ($CmVersion)"

$HasJava   = (-not $UseDocker) -and ($null -ne (Get-Command java -ErrorAction SilentlyContinue))
$HasDocker = $null -ne (Get-Command docker -ErrorAction SilentlyContinue)

if (-not $HasJava -and -not $HasDocker) {
    throw "Neither 'java' nor 'docker' was found on PATH. Install OpenJDK 17+ or start Docker."
}

function Invoke-Tlc {
    param(
        [string]$Label,
        [string]$Module,
        [string]$Config,
        [string]$JsonTracePath = "",
        [switch]$ExpectFailure
    )
    Write-Host ""
    Write-Host "=== Running TLC: $Label ($Module / $Config) ===" -ForegroundColor Cyan

    $tlcFlags = @("-workers", "auto", "-cleanup", "-config", $Config, $Module)
    if ($ExpectFailure) {
        $tlcFlags = @("-noGenerateSpecTE") + $tlcFlags
    }
    if (-not $JsonTracePath) {
        # Bounded model checking intentionally terminates at MAX_EVENTS / Error states;
        # trace validation keeps deadlock checking ON so any rejected step fails loudly.
        $tlcFlags = @("-deadlock") + $tlcFlags
    }

    # Resolve trace path before changing working directory so relative paths
    # from the caller's cwd work identically under local Java and Docker.
    $ResolvedTrace = ""
    if ($JsonTracePath) {
        $ResolvedTrace = (Resolve-Path $JsonTracePath).Path -replace '^\\\\\?\\', ''
    }

    $exitCode = 0
    if ($HasJava) {
        Push-Location $ScriptDir
        try {
            $oldJson = $env:JSON
            if ($ResolvedTrace) { $env:JSON = $ResolvedTrace }
            & java -XX:+UseParallelGC -cp "$TlaJar;$CmJar" tlc2.TLC @tlcFlags
            $exitCode = $LASTEXITCODE
            if ($null -eq $oldJson) { Remove-Item Env:JSON -ErrorAction SilentlyContinue } else { $env:JSON = $oldJson }
        } finally {
            Pop-Location
        }
    } else {
        $MountDir = $ScriptDir -replace '^\\\\\?\\', ''
        $dockerArgs = @(
            "run", "--rm",
            "-v", "${MountDir}:/specs",
            "-w", "/specs"
        )
        if ($ResolvedTrace) {
            $TraceParent = Split-Path -Parent $ResolvedTrace
            $TraceName   = Split-Path -Leaf $ResolvedTrace
            $dockerArgs += @("-v", "${TraceParent}:/traces:ro", "-e", "JSON=/traces/$TraceName")
        }
        $dockerArgs += @(
            "eclipse-temurin:21-jre-alpine",
            "java", "-XX:+UseParallelGC",
            "-cp", "/specs/.cache/tla2tools-$TlaVersion.jar:/specs/.cache/CommunityModules-deps-$CmVersion.jar",
            "tlc2.TLC"
        ) + $tlcFlags
        & docker @dockerArgs
        $exitCode = $LASTEXITCODE
    }

    if ($ExpectFailure) {
        if ($exitCode -eq 0) {
            throw "Expected TLC to REJECT '$Label', but it unexpectedly passed!"
        }
        Write-Host "OK: TLC rejected invalid trace '$Label' as expected (exit $exitCode)." -ForegroundColor Green
    } else {
        if ($exitCode -ne 0) {
            exit $exitCode
        }
    }
}

if ($TraceFile) {
    Invoke-Tlc -Label "Trace: $(Split-Path -Leaf $TraceFile)" -Module "DurabilityTrace.tla" -Config "DurabilityTrace.cfg" -JsonTracePath $TraceFile
    Write-Host ""
    Write-Host "Trace validated successfully against DurabilityProtocol.tla!" -ForegroundColor Green
    exit 0
}

if ($ValidateRustTraces) {
    $TraceDir = Join-Path $ScriptDir "traces"
    New-Item -ItemType Directory -Force -Path $TraceDir | Out-Null

    Write-Host "=== Running Rust durability trace-emitting tests ===" -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        $env:DRASI_TLA_TRACE_DIR = $TraceDir
        & cargo test -p lib-integration-tests --test tla_trace_validation -- --test-threads=1
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Remove-Item Env:DRASI_TLA_TRACE_DIR -ErrorAction SilentlyContinue
        Pop-Location
    }

    $traces = Get-ChildItem -Path $TraceDir -Filter "*.ndjson" | Sort-Object Name
    if ($traces.Count -eq 0) {
        throw "No .ndjson traces were emitted into $TraceDir!"
    }
    foreach ($t in $traces) {
        Invoke-Tlc -Label "Rust Trace: $($t.Name)" -Module "DurabilityTrace.tla" -Config "DurabilityTrace.cfg" -JsonTracePath $t.FullName
    }

    # Negative sanity check: verify DurabilityTrace.tla rejects a protocol violation
    # (committing a reaction checkpoint for seq=1 without first delivering the side effect).
    $BadTrace = Join-Path $TraceDir "_negative_violation.ndjson"
    @(
        '{"action":"WalStartAppend","seq":1}'
        '{"action":"WalCommitAppend","seq":1,"walPersisted":[1],"walCommittedMax":1,"walPrunedUpTo":0}'
        '{"action":"QueryBeginAndStage","seq":1}'
        '{"action":"QueryCommit","sourceSeq":1,"resultSeq":1,"outbox":[1],"appliedSeqs":[1],"liveCount":1}'
        '{"action":"ReactionCommitCheckpoint","seq":1,"gen":0}'
    ) | Set-Content -Path $BadTrace -Encoding utf8NoBOM
    try {
        Invoke-Tlc -Label "Negative sanity check (checkpoint without side effect)" -Module "DurabilityTrace.tla" -Config "DurabilityTrace.cfg" -JsonTracePath $BadTrace -ExpectFailure
    } finally {
        Remove-Item -Force $BadTrace -ErrorAction SilentlyContinue
    }

    Write-Host ""
    Write-Host "All Rust durability traces validated against DurabilityProtocol.tla!" -ForegroundColor Green
    exit 0
}

$Runs = @(
    @{ Name = "DurabilityProtocolStrict";    Module = "DurabilityProtocol.tla";   Config = "DurabilityProtocolStrict.cfg" },
    @{ Name = "DurabilityProtocolAutoReset"; Module = "DurabilityProtocol.tla";   Config = "DurabilityProtocolAutoReset.cfg" },
    @{ Name = "MultiQueryWalPruning";        Module = "MultiQueryWalPruning.tla"; Config = "MultiQueryWalPruning.cfg" },
    @{ Name = "SessionAtomicity";            Module = "SessionAtomicity.tla";     Config = "SessionAtomicity.cfg" }
)

if ($Spec -ne "all") {
    $Runs = $Runs | Where-Object { $_.Name -eq $Spec -or $_.Module -eq $Spec }
    if ($Runs.Count -eq 0) {
        throw "Unknown spec '$Spec'. Valid names: all, DurabilityProtocolStrict, DurabilityProtocolAutoReset, MultiQueryWalPruning, SessionAtomicity"
    }
}

foreach ($run in $Runs) {
    Invoke-Tlc -Label $run.Name -Module $run.Module -Config $run.Config
}

Write-Host ""
Write-Host "All TLA+ model checks passed!" -ForegroundColor Green
