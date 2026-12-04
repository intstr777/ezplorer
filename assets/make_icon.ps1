# Draws Ezplorer's icon: an amber folder whose front holds two side-by-side panes (the app's
# dual-pane layout), the left one with a blue selected row. Each size is drawn on its own grid
# so the small ones stay sharp. Writes icon-<size>.png and ezplorer.ico (PNG entries) here.
Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256

function RoundRect([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath
    $d = [Math]::Max(0.5, [Math]::Min($r * 2, [Math]::Min($w, $h)))
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    $p
}
function C([string]$hex, [int]$a = 255) {
    [Drawing.Color]::FromArgb($a, [Convert]::ToInt32($hex.Substring(0, 2), 16), [Convert]::ToInt32($hex.Substring(2, 2), 16), [Convert]::ToInt32($hex.Substring(4, 2), 16))
}

$pngs = @()
foreach ($s in $sizes) {
    $bmp = New-Object Drawing.Bitmap $s, $s, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    $g.Clear([Drawing.Color]::Transparent)
    $u = $s / 32.0          # drawn on a 32-unit grid
    $small = $s -lt 32

    # back of the folder with its tab
    $back = RoundRect (1.5 * $u) (4 * $u) (29 * $u) (22 * $u) (2.5 * $u)
    $g.FillPath((New-Object Drawing.SolidBrush (C 'D9900F')), $back)
    $tab = RoundRect (1.5 * $u) (2.5 * $u) (12 * $u) (6 * $u) (2 * $u)
    $g.FillPath((New-Object Drawing.SolidBrush (C 'D9900F')), $tab)

    # front of the folder
    $front = New-Object Drawing.RectangleF (1.5 * $u), (8 * $u), (29 * $u), (21.5 * $u)
    $fill = New-Object Drawing.Drawing2D.LinearGradientBrush $front, (C 'FFD45C'), (C 'F4AE1E'), 90.0
    $g.FillPath($fill, (RoundRect $front.X $front.Y $front.Width $front.Height (2.5 * $u)))

    # the two panes
    $top = 11.5 * $u; $h = 15 * $u; $w = 10.5 * $u
    $r = if ($small) { 1 * $u } else { 1.5 * $u }
    foreach ($left in @((4.5 * $u), (17 * $u))) {
        $g.FillPath((New-Object Drawing.SolidBrush (C 'FFFFFF' 245)), (RoundRect $left $top $w $h $r))
    }
    $blue = New-Object Drawing.SolidBrush (C '2563D9')
    $grey = New-Object Drawing.SolidBrush (C '9AA6B8')
    if ($small) {
        # just the selected row, so the panes still read at 16 px
        $g.FillRectangle($blue, 6 * $u, 14 * $u, 7.5 * $u, 3 * $u)
        if ($s -ge 24) { $g.FillRectangle($grey, 18.5 * $u, 14 * $u, 7.5 * $u, 2 * $u) }
    } else {
        $rowH = 1.6 * $u; $gap = 3.2 * $u
        for ($i = 0; $i -lt 4; $i++) {
            $y = 13.6 * $u + $i * $gap
            $lw = if ($i % 2) { 5.5 * $u } else { 7.5 * $u }
            # left pane: the first row is selected (blue band), the others grey lines
            if ($i -eq 0) {
                $g.FillPath($blue, (RoundRect (5.5 * $u) ($y - 0.9 * $u) (8.5 * $u) ($rowH + 1.8 * $u) (0.6 * $u)))
                $g.FillRectangle((New-Object Drawing.SolidBrush (C 'FFFFFF')), 6.5 * $u, $y, $lw - 1 * $u, $rowH)
            } else {
                $g.FillRectangle($grey, 6.5 * $u, $y, $lw, $rowH)
            }
            $rw = if ($i % 2) { 7.5 * $u } else { 5.5 * $u }
            $g.FillRectangle($grey, 18.5 * $u, $y, $rw, $rowH)
        }
    }
    # a thin darker edge so it holds on light backgrounds
    if (-not $small) {
        $edge = New-Object Drawing.Pen (C 'C27C0A' 160), ([Math]::Max(1, 0.5 * $u))
        $g.DrawPath($edge, (RoundRect $front.X $front.Y $front.Width $front.Height (2.5 * $u)))
    }
    $g.Dispose()
    $file = Join-Path $here "icon-$s.png"
    $bmp.Save($file, [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $pngs += , @($s, [IO.File]::ReadAllBytes($file))
}

# ICO: a directory of PNG images (Windows Vista and later read PNG entries at every size)
$ms = New-Object IO.MemoryStream
$w = New-Object IO.BinaryWriter $ms
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$pngs.Count)
$offset = 6 + 16 * $pngs.Count
foreach ($p in $pngs) {
    $dim = if ($p[0] -ge 256) { 0 } else { $p[0] }
    $w.Write([byte]$dim); $w.Write([byte]$dim); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$p[1].Length); $w.Write([uint32]$offset)
    $offset += $p[1].Length
}
foreach ($p in $pngs) { $w.Write([byte[]]$p[1]) }
$w.Flush()
[IO.File]::WriteAllBytes((Join-Path $here 'ezplorer.ico'), $ms.ToArray())
"wrote ezplorer.ico with sizes $($sizes -join ', ')"
