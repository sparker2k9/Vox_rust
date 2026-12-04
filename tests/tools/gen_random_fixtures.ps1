# Independent reference implementation of java.util.Random used to generate
# committed fixture data for the Rust tests. This script is written directly
# from the documented java.util.Random algorithm and uses System.Numerics
# BigInteger for all 48-bit state arithmetic, so it cannot repeat an
# implementation mistake made in Rust (or vice versa).
#
# nextDouble/nextFloat are emitted as exact integer numerators
# (value = numerator / 2^53 or / 2^24, both exact powers of two, so the
# double/float results are bit-exact and platform independent).
# nextGaussian is NOT emitted: it depends on StrictMath.log which only a real
# JVM can generate authoritatively; the differential harness covers it when
# java/javac are available.
#
# Usage: powershell -File gen_random_fixtures.ps1 -OutPath <path>

param(
    [Parameter(Mandatory = $true)][string]$OutPath
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot '..\..\scripts\common.ps1')

$MULT = [bigint]25214903917          # 0x5DEECE66D
$ADD = [bigint]11                    # 0xB
$MASK = [bigint]::Pow([bigint]2, 48) - [bigint]1
$I32_MAX_POS = [bigint]2147483648
$I32_RANGE = [bigint]4294967296
$I64_TWO = [bigint]18446744073709551616
$I64_HALF = [bigint]9223372036854775808

$script:STATE = [bigint]0

function Set-Seed([long]$seed) {
    $script:STATE = (([bigint]$seed) -bxor $MULT) -band $MASK
    # Java setSeed also clears the cached Gaussian; not modeled here because
    # this script does not generate Gaussians.
}

function Next-Bits([int]$bits) {
    $script:STATE = (($script:STATE * $MULT) + $ADD) -band $MASK
    $v = $script:STATE -shr (48 - $bits)
    # Reinterpret the low 32 bits as signed (only matters for bits = 32).
    if ($v -ge $I32_MAX_POS) { $v = $v - $I32_RANGE }
    return [int64]$v
}

function Next-Int {
    return (Next-Bits 32)
}

function Next-Int-Bound([int]$bound) {
    if (([bigint]$bound -band ([bigint](-$bound))) -eq [bigint]$bound) {
        # Power of two: (int)((bound * (long)next(31)) >> 31)
        $prod = [bigint]$bound * [bigint](Next-Bits 31)
        $v = $prod -shr 31
        if ($v -ge $I32_MAX_POS) { $v = $v - $I32_RANGE }
        return [int64]$v
    }
    while ($true) {
        $bits = Next-Bits 31
        $val = [int64](([bigint]$bits) % ([bigint]$bound))
        # Java: if (bits - val + (bound - 1) < 0) retry, with 32-bit wrapping.
        $chk = [bigint]$bits - [bigint]$val + [bigint]($bound - 1)
        if ($chk -ge $I32_MAX_POS) { $chk = $chk - $I32_RANGE }
        if ($chk -lt 0) { continue }
        return $val
    }
}

function Next-Long {
    $hi = Next-Bits 32
    $lo = Next-Bits 32
    $x = ([bigint]$hi) * [bigint]4294967296 + [bigint]$lo
    $r = [bigint]::Remainder($x, $I64_TWO)
    if ($r -ge $I64_HALF) { $r = $r - $I64_TWO }
    return [int64]$r
}

function Next-Double-Num {
    # ((next(26) << 27) + next(27)) — the exact 53-bit numerator of
    # nextDouble (value = num / 2^53).
    $a = [bigint](Next-Bits 26)
    $b = [bigint](Next-Bits 27)
    return ($a * [bigint]134217728 + $b)
}

function Next-Float-Num {
    # next(24) — the exact 24-bit numerator of nextFloat (value = num / 2^24).
    return (Next-Bits 24)
}

function Ints-To-Json([int64[]]$values) {
    return ("[" + (($values | ForEach-Object { [string]$_ }) -join ",") + "]")
}

function Bigs-To-Json([bigint[]]$values) {
    return ("[" + (($values | ForEach-Object { [string]$_ }) -join ",") + "]")
}

$seeds = [long[]]@(
    0, 1, -1, 123456789,
    [long]::MinValue, [long]::MaxValue,
    4811293544703139325, 999999999999999999
)

$cases = New-Object System.Collections.Generic.List[string]
foreach ($seed in $seeds) {
    Set-Seed $seed

    $bits31 = New-Object System.Collections.Generic.List[object]
    $bits16 = New-Object System.Collections.Generic.List[object]
    $ints = New-Object System.Collections.Generic.List[object]
    $b10 = New-Object System.Collections.Generic.List[object]
    $b97 = New-Object System.Collections.Generic.List[object]
    $longs = New-Object System.Collections.Generic.List[object]
    $dnums = New-Object System.Collections.Generic.List[object]
    $fnums = New-Object System.Collections.Generic.List[object]

    1..6 | ForEach-Object { [void]$bits31.Add((Next-Bits 31)) }
    1..4 | ForEach-Object { [void]$bits16.Add((Next-Bits 16)) }
    1..8 | ForEach-Object { [void]$ints.Add((Next-Int)) }
    1..8 | ForEach-Object { [void]$b10.Add((Next-Int-Bound 10)) }
    1..4 | ForEach-Object { [void]$b97.Add((Next-Int-Bound 97)) }
    1..4 | ForEach-Object { [void]$longs.Add((Next-Long)) }
    1..4 | ForEach-Object { [void]$dnums.Add((Next-Double-Num)) }
    1..3 | ForEach-Object { [void]$fnums.Add((Next-Float-Num)) }

    $case = @"
  {
    "seed": $seed,
    "next_bits31": $(Ints-To-Json $bits31.ToArray()),
    "next_bits16": $(Ints-To-Json $bits16.ToArray()),
    "next_int": $(Ints-To-Json $ints.ToArray()),
    "next_int_bound_10": $(Ints-To-Json $b10.ToArray()),
    "next_int_bound_97": $(Ints-To-Json $b97.ToArray()),
    "next_long": $(Ints-To-Json $longs.ToArray()),
    "next_double_num": $(Bigs-To-Json $dnums.ToArray()),
    "next_float_num": $(Ints-To-Json $fnums.ToArray())
  }
"@
    [void]$cases.Add($case)
}

$header = @"
{
  "_comment": [
    "Fixture sequences for the JavaRandom implementation.",
    "Generated by tests/tools/gen_random_fixtures.ps1, an independent",
    "BigInteger implementation of the documented java.util.Random",
    "algorithm. next_double_num / next_float_num are exact numerators:",
    "nextDouble() = num / 2^53, nextFloat() = num / 2^24.",
    "nextGaussian is covered by the Java differential harness when a JDK",
    "is available."
  ],
  "generator": "gen_random_fixtures.ps1 (BigInteger reference)",
  "has_gaussian": false,
  "cases": [
"@
$body = ($cases -join ",`n")
$footer = "`n  ]`n}`n"
# Write UTF-8 *without* BOM so strict JSON parsers accept the file.
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText($OutPath, $header + "`n" + $body + $footer, $utf8NoBom)
Write-Host "Wrote fixtures for $($seeds.Count) seeds to $OutPath"
