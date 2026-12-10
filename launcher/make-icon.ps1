# Draws icon.ico and icon-256.png: a rounded night-purple tile with a striped sunset sun over a glowing horizon.
# Small sizes drop the stripes so the shape stays clear. Run: powershell -File make-icon.ps1
Add-Type -AssemblyName System.Drawing
$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
function New-Rounded([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath
    $d = 2 * $r
    $p.AddArc($x, $y, $d, $d, 180, 90); $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90); $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure(); $p
}
$pngs = foreach ($n in $sizes) {
    $bmp = New-Object Drawing.Bitmap $n, $n
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'
    $small = $n -le 24
    $m = if ($small) { 0 } else { $n * 0.04 }          # margin, so big sizes don't touch the edge
    $s = $n - 2 * $m
    $tile = New-Rounded $m $m $s $s ($s * 0.23)
    $full = New-Object Drawing.RectangleF $m, $m, $s, $s
    # Night sky: deep purple at the top to magenta at the bottom.
    $sky = New-Object Drawing.Drawing2D.LinearGradientBrush $full, ([Drawing.Color]::FromArgb(255, 24, 12, 48)), ([Drawing.Color]::FromArgb(255, 92, 22, 96)), 90
    $g.FillPath($sky, $tile)
    $g.SetClip($tile)

    # The sun: gold at the top to hot pink at the bottom.
    $cx = $n / 2; $cy = $m + $s * 0.50; $r = $s * 0.33
    $sunRect = New-Object Drawing.RectangleF ($cx - $r), ($cy - $r), (2 * $r), (2 * $r)
    $sun = New-Object Drawing.Drawing2D.LinearGradientBrush $sunRect, ([Drawing.Color]::FromArgb(255, 255, 214, 102)), ([Drawing.Color]::FromArgb(255, 255, 61, 127)), 90
    $g.FillEllipse($sun, $sunRect)
    if (-not $small) {
        # Retro stripes across the sun's lower half, thicker towards the bottom, in the sky's own colours.
        $y = $cy + $r * 0.12; $gap = $s * 0.018
        foreach ($k in 1..4) {
            $g.FillRectangle($sky, $cx - $r - 1, $y, 2 * $r + 2, $gap * $k * 0.9)
            $y += $gap * $k * 0.9 + $s * 0.055
        }
    }
    # A horizon glow line under the sun.
    $hz = $m + $s * 0.86
    $glow = New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(150, 255, 120, 170))
    if (-not $small) { $g.FillRectangle($glow, $m, $hz, $s, [Math]::Max(1, $s * 0.012)) }

    $g.ResetClip()
    # A thin light rim, so the tile stands out on dark taskbars.
    if (-not $small) {
        $rim = New-Object Drawing.Pen ([Drawing.Color]::FromArgb(70, 255, 255, 255)), ([Math]::Max(1, $s * 0.012))
        $g.DrawPath($rim, (New-Rounded ($m + $s * 0.006) ($m + $s * 0.006) ($s * 0.988) ($s * 0.988) ($s * 0.225)))
    }
    $g.Dispose()
    $ms = New-Object IO.MemoryStream
    if ($n -ge 256) { $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png) }
    else {
        # Sizes below 256 as a plain 32-bit bitmap: every icon reader handles those (System.Drawing garbles PNG ones).
        $data = $bmp.LockBits((New-Object Drawing.Rectangle 0, 0, $n, $n), 'ReadOnly', 'Format32bppArgb')
        $px = New-Object byte[] ($data.Stride * $n)
        [Runtime.InteropServices.Marshal]::Copy($data.Scan0, $px, 0, $px.Length); $bmp.UnlockBits($data)
        $bw = New-Object IO.BinaryWriter $ms
        $bw.Write([uint32]40); $bw.Write([int32]$n); $bw.Write([int32](2 * $n)); $bw.Write([uint16]1); $bw.Write([uint16]32)
        $bw.Write([uint32]0); $bw.Write([uint32]0); $bw.Write([int32]0); $bw.Write([int32]0); $bw.Write([uint32]0); $bw.Write([uint32]0)
        for ($row = $n - 1; $row -ge 0; $row--) { $bw.Write($px, $row * $data.Stride, 4 * $n) } # bottom-up BGRA
        $bw.Write((New-Object byte[] ((([int][Math]::Ceiling($n / 32)) * 4) * $n)))               # AND mask, all opaque (alpha decides)
        $bw.Flush()
    }
    $bmp.Dispose()
    , $ms.ToArray()
}
# ICO container: bitmap entries, PNG for 256.
$out = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $out
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $sz = $sizes[$i] % 256
    $w.Write([byte]$sz); $w.Write([byte]$sz); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$pngs[$i].Length); $w.Write([uint32]$offset)
    $offset += $pngs[$i].Length
}
foreach ($p in $pngs) { $w.Write($p) }
[IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'icon.ico'), $out.ToArray())
[IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'icon-256.png'), $pngs[-1])
