[CmdletBinding()]
param(
    [switch]$Init,
    [switch]$Dump,
    [string]$Disasm,
    [switch]$Build,
    [string]$Src = (Join-Path $env:LOCALAPPDATA 'revictory\shader-replace-src'),
    [string]$DumpDir = (Join-Path $env:LOCALAPPDATA 'revictory\shader-dump'),
    [string]$Out,
    [ValidateSet('release', 'diag')]
    [string]$Profile = 'release',
    [string]$Dxc,
    [string]$Exe
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) {
    $Out = Join-Path $root "target\$Profile\shader-replace"
}

function Resolve-Dxc {
    param([string]$Explicit)
    $candidates = @()
    if ($Explicit) { $candidates += $Explicit }
    if ($env:VICTORY_PC_DXC) { $candidates += $env:VICTORY_PC_DXC }
    $candidates += (Join-Path $env:LOCALAPPDATA 'revictory\tools\dxc\bin\x64\dxc.exe')
    $inPath = Get-Command dxc.exe -ErrorAction SilentlyContinue
    if ($inPath) { $candidates += $inPath.Source }
    $kits = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
    if (Test-Path -LiteralPath $kits -PathType Container) {
        Get-ChildItem -LiteralPath $kits -Directory | Sort-Object Name -Descending | ForEach-Object {
            $candidates += (Join-Path $_.FullName 'x64\dxc.exe')
        }
    }
    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    throw "dxc.exe not found. Install it under $env:LOCALAPPDATA\revictory\tools\dxc\bin\x64\dxc.exe or pass -Dxc <path>."
}

$abiHeader = @'
// ReVIctory Host Shader ABI Helpers (SM 6.6)
//
// Host bindings declared by ReVIctory's translated HostShader interface:
//   - User data:         cbuffer UserData : register(b0, space0) { uint4 ud[N/4]; }
//                        Each Table dword holds the direct descriptor byte offset:
//                        (index * 32) for CBV/SRV/UAV tables, (index * 16) for sampler tables.
//   - Immediate samplers: SamplerState s0..sN : register(s0, space0)
//   - Root views:        b<slot>, t<slot>, u<slot> in space1 (raw ByteAddressBuffer / RWByteAddressBuffer)
//                        Note: with -Fast / VICTORY_PORT_CBV=1, root CBVs are bound as raw SRVs t<slot> space1.
//   - Lifted TLASes:     RaytracingAccelerationStructure : register(t230..t241, space1)
//   - Per-view strides:  ByteAddressBuffer : register(t255, space1)
//   - Memory emulation:  t254 (pages), t252 (page VAs), u253 (faults) in space1
//
// Do NOT add [RootSignature(...)] to replacement shaders (RTS0 is refused by shader_replace.rs).
// Compile with: scripts\shader-replace.ps1 -Build

#ifndef REVICTORY_ABI_HLSLI
#define REVICTORY_ABI_HLSLI

// Default AMD RX 9070 XT / 2M-view heap with raw twins enabled (check startup log:
// "host view heaps hold <views> views ... raw_twins=true").
#ifndef REVICTORY_VIEW_LIMIT
#define REVICTORY_VIEW_LIMIT 2097151u
#endif

#ifndef REVICTORY_RAW_TWINS
#define REVICTORY_RAW_TWINS 2097152u
#endif

// Descriptor-table CBV/SRV/UAV slot index (clamped to host null slot).
inline uint rv_table_slot(uint table_ud_bytes, uint byte_offset) {
    return min((table_ud_bytes + byte_offset) >> 5u, REVICTORY_VIEW_LIMIT);
}

// Raw-twin slot index for a raw ByteAddressBuffer or (with VICTORY_PORT_CBV=1) table CBV.
inline uint rv_raw_slot(uint slot) {
    return min(slot, REVICTORY_VIEW_LIMIT) + REVICTORY_RAW_TWINS;
}

inline uint rv_table_raw_slot(uint table_ud_bytes, uint byte_offset) {
    return rv_raw_slot(rv_table_slot(table_ud_bytes, byte_offset));
}

// Sampler-table slot index into SamplerDescriptorHeap[].
inline uint rv_sampler_slot(uint sampler_table_ud_bytes, uint byte_offset) {
    return (sampler_table_ud_bytes + byte_offset) >> 4u;
}

// Read one 32-bit dword from a table constant buffer under -Fast (VICTORY_PORT_CBV=1, raw twin).
inline uint rv_cbv_load(uint table_ud_bytes, uint table_byte_offset, uint cbv_byte_offset) {
    ByteAddressBuffer buf = ResourceDescriptorHeap[rv_table_raw_slot(table_ud_bytes, table_byte_offset)];
    return buf.Load(cbv_byte_offset);
}

inline uint4 rv_cbv_load4(uint table_ud_bytes, uint table_byte_offset, uint cbv_byte_offset) {
    ByteAddressBuffer buf = ResourceDescriptorHeap[rv_table_raw_slot(table_ud_bytes, table_byte_offset)];
    return buf.Load4(cbv_byte_offset);
}

#endif // REVICTORY_ABI_HLSLI
'@

if (-not ($Init -or $Dump -or $Disasm -or $Build)) {
    Write-Host @"
ReVIctory shader-replace helper

Usage:
  .\scripts\shader-replace.ps1 -Init                 # Create $Src\revictory_abi.hlsli
  .\scripts\shader-replace.ps1 -Dump [-Exe <path>]   # Launch game with VICTORY_SHADER_SAVE=$DumpDir
  .\scripts\shader-replace.ps1 -Disasm <16-hex-hash> # Disassemble dumped .dxil via dxc -dumpbin
  .\scripts\shader-replace.ps1 -Build [-Src <dir>]   # Compile <hash>.<stage>.hlsl -> $Out\*.dxil
"@
    exit 0
}

if ($Init) {
    New-Item -ItemType Directory -Force -Path $Src | Out-Null
    $hdrPath = Join-Path $Src 'revictory_abi.hlsli'
    Set-Content -LiteralPath $hdrPath -Value $abiHeader -Encoding UTF8
    Write-Host "Wrote ABI header: $hdrPath"
    Write-Host "Place overrides in: $Src\<16-hex-hash>.<compute|pixel|vertex|mesh|geometry>.hlsl"
}

if ($Dump) {
    New-Item -ItemType Directory -Force -Path $DumpDir | Out-Null
    $play = Join-Path $PSScriptRoot 'play.ps1'
    $playArgs = @('-Build', $Profile, '-Log', '-More', @{ VICTORY_SHADER_SAVE = $DumpDir })
    if ($Exe) { $playArgs += @('-Exe', $Exe) }
    Write-Host "Launching via play.ps1 with VICTORY_SHADER_SAVE=$DumpDir ..."
    & $play @playArgs
    exit $LASTEXITCODE
}

if ($Disasm) {
    $dxcExe = Resolve-Dxc -Explicit $Dxc
    $matches = Get-ChildItem -LiteralPath $DumpDir -Filter "$Disasm*.dxil" -ErrorAction SilentlyContinue
    if (-not $matches) {
        throw "No dumped .dxil files matching '$Disasm*.dxil' found in $DumpDir. Run with -Dump first."
    }
    foreach ($file in $matches) {
        $outLl = [System.IO.Path]::ChangeExtension($file.FullName, '.ll')
        Write-Host "Disassembling $($file.Name) -> $outLl"
        & $dxcExe -dumpbin $file.FullName | Set-Content -LiteralPath $outLl -Encoding UTF8
        if ($LASTEXITCODE -ne 0) { throw "dxc -dumpbin failed for $($file.FullName)" }
        Write-Host "--- Resource bindings in $($file.Name) ---"
        Select-String -LiteralPath $outLl -Pattern 'Resource Bindings:|; Name |; --------|^; [a-zA-Z0-9_]+ +(cbuffer|texture|sampler|UAV|RTAccelerationStructure)|^; Note: shader requires' |
            Select-Object -First 30 | ForEach-Object { $_.Line }
    }
}

if ($Build) {
    $dxcExe = Resolve-Dxc -Explicit $Dxc
    if (-not (Test-Path -LiteralPath $Src -PathType Container)) {
        throw "Source folder not found: $Src (run with -Init first)"
    }
    New-Item -ItemType Directory -Force -Path $Out | Out-Null
    $stageProfile = @{
        compute  = 'cs_6_6'
        pixel    = 'ps_6_6'
        vertex   = 'vs_6_6'
        mesh     = 'ms_6_6'
        geometry = 'gs_6_6'
    }
    $sources = Get-ChildItem -LiteralPath $Src -Filter '*.hlsl' -File | Sort-Object Name
    if (-not $sources) {
        Write-Host "No .hlsl files found in $Src"
        exit 0
    }
    $built = 0
    foreach ($f in $sources) {
        if ($f.Name -notmatch '^([0-9a-f]{16})\.(compute|pixel|vertex|mesh|geometry)\.hlsl$') {
            Write-Warning "Skipping $($f.Name): expected <16 lower-case hex>.<compute|pixel|vertex|mesh|geometry>.hlsl"
            continue
        }
        $hash = $Matches[1]
        $stage = $Matches[2]
        $prof = $stageProfile[$stage]
        $dest = Join-Path $Out "$hash.$stage.dxil"
        Write-Host "Compiling $($f.Name) ($prof) -> $dest"
        & $dxcExe -T $prof -E main -O3 -Qstrip_reflect -I $Src -Fo $dest $f.FullName
        if ($LASTEXITCODE -ne 0) {
            throw "DXC failed compiling $($f.FullName)"
        }
        $built++
    }
    Write-Host "Built $built shader replacement(s) into $Out"
    Write-Host "ReVIctory loads them automatically from $Out (or set VICTORY_SHADER_REPLACE=$Out)."
}
