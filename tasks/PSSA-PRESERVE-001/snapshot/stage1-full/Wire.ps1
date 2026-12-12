#Requires -Version 7.6.11
# Bounded lossless transfer of one report. READY and GO remain plain text.
function ConvertTo-SuiteFrame {
    param([Parameter(Mandatory)][string]$Json)
    $encoding = [Text.UTF8Encoding]::new($false,$true)
    $raw = $encoding.GetBytes($Json)
    if ($raw.Length -ge 30720) { throw 'UncompressedLimit' }
    $bytes = [IO.MemoryStream]::new()
    try {
        $gzip = [IO.Compression.GZipStream]::new($bytes, [IO.Compression.CompressionLevel]::Fastest, $true)
        try { $gzip.Write($raw,0,$raw.Length) } finally { $gzip.Dispose() }
        $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($raw))
        $value = 'G1 ' + $raw.Length + ' ' + $hash + ' ' + [Convert]::ToBase64String($bytes.ToArray())
        if ($value.Length -ge 30720) { throw 'FrameLimit' }
        return $value
    } finally { $bytes.Dispose() }
}

function ConvertFrom-SuiteFrame {
    param([Parameter(Mandatory)][string]$Frame)
    if ($Frame.Length -ge 30720 -or $Frame -cnotmatch '\AG1 ([1-9][0-9]{0,4}) ([0-9A-F]{64}) ([A-Za-z0-9+/]+={0,2})\z') {
        throw 'FrameShape'
    }
    $size = [int]$Matches[1]
    $expected = $Matches[2]
    if ($size -ge 30720) { throw 'UncompressedLimit' }
    $stream = [IO.MemoryStream]::new([Convert]::FromBase64String($Matches[3]),$false)
    try {
        $gzip = [IO.Compression.GZipStream]::new($stream,[IO.Compression.CompressionMode]::Decompress)
        try {
            $raw = [byte[]]::new($size)
            $gzip.ReadExactly($raw,0,$size)
            if ($gzip.ReadByte() -ne -1) { throw 'FrameOverflow' }
        } finally { $gzip.Dispose() }
    } finally { $stream.Dispose() }
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($raw)) -cne $expected) {
        throw 'FrameDigest'
    }
    $value = [Text.UTF8Encoding]::new($false,$true).GetString($raw)
    if ($value.Contains("`r") -or $value.Contains("`n")) { throw 'FrameNewline' }
    if (-not [string]::Equals((ConvertTo-SuiteFrame $value),$Frame,[StringComparison]::Ordinal)) { throw 'NonCanonicalFrame' }
    return $value
}
