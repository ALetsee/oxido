# Dibuja oxido.ico:  icono.ps1 -Salida oxido.ico [-Muestra muestra.png]
param([Parameter(Mandatory)][string]$Salida, [string]$Muestra, [string]$Anterior)
Add-Type -AssemblyName System.Drawing

function New-Squircle([float]$x, [float]$y, [float]$w, [float]$r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90); $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $w - $d, $d, $d, 0, 90); $p.AddArc($x, $y + $w - $d, $d, $d, 90, 90)
    $p.CloseFigure(); $p
}
function Get-Color([string]$h) { [Drawing.ColorTranslator]::FromHtml($h) }

# Todo en una base de 256; se dibuja al cuádruple y se reduce, para que los bordes salgan limpios.
function New-Icon([int]$size) {
    $big = $size * 4
    $b = New-Object Drawing.Bitmap $big, $big
    $g = [Drawing.Graphics]::FromImage($b)
    $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'Half'
    $g.ScaleTransform($big / 256, $big / 256)
    $small = $size -le 24
    $m = if ($small) { 2 } else { 10 }
    $box = New-Squircle $m $m (256 - 2 * $m) 60
    # Negro, con un borde algo más claro para que se distinga en una barra de tareas oscura.
    $grad = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.PointF]::new(0, 0)), ([Drawing.PointF]::new(0, 256)), (Get-Color '#26262B'), (Get-Color '#08080A')
    $g.FillPath($grad, $box)
    $edge = New-Object Drawing.Pen (Get-Color '#45454D'), $(if ($small) { 9 } else { 4 })
    $g.DrawPath($edge, $box)
    # Engranaje de color óxido; en pequeño, menos dientes y más gruesos.
    $rust = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.PointF]::new(0, 40)), ([Drawing.PointF]::new(0, 216)), (Get-Color '#FF8A3D'), (Get-Color '#C8401F')
    $teeth = if ($small) { 8 } else { 12 }
    $r = if ($small) { 74 } else { 68 }
    $half = if ($small) { 15 } else { 10 }
    $high = if ($small) { 26 } else { 20 }
    for ($k = 0; $k -lt $teeth; $k++) {
        $st = $g.Save()
        $g.TranslateTransform(128, 128); $g.RotateTransform(360 / $teeth * $k)
        $g.FillPolygon((New-Object Drawing.SolidBrush (Get-Color $(if ($k * 4 -lt $teeth -or $k * 4 -gt 3 * $teeth) { '#FF8A3D' } elseif ($k * 4 -eq $teeth -or $k * 4 -eq 3 * $teeth) { '#E4662E' } else { '#C8401F' }))), [Drawing.PointF[]]@(
            [Drawing.PointF]::new(-$half, -$r + 6), [Drawing.PointF]::new(-$half * 0.7, -$r - $high), [Drawing.PointF]::new($half * 0.7, -$r - $high), [Drawing.PointF]::new($half, -$r + 6)))
        $g.Restore($st)
    }
    $hole = if ($small) { 50 } else { 50 }
    $g.FillEllipse($rust, 128 - $r, 128 - $r, 2 * $r, 2 * $r)
    $g.FillEllipse((New-Object Drawing.SolidBrush (Get-Color '#111114')), 128 - $hole, 128 - $hole, 2 * $hole, 2 * $hole)
    # Punto de grabar.
    $dot = if ($small) { 32 } else { 30 }
    $red = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.PointF]::new(0, 90)), ([Drawing.PointF]::new(0, 166)), (Get-Color '#FF5A5F'), (Get-Color '#E0263C')
    $g.FillEllipse($red, 128 - $dot, 128 - $dot, 2 * $dot, 2 * $dot)
    $g.Dispose()
    $o = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($o)
    $g.InterpolationMode = 'HighQualityBicubic'; $g.PixelOffsetMode = 'Half'; $g.CompositingMode = 'SourceCopy'
    $g.DrawImage($b, 0, 0, $size, $size)
    $g.Dispose(); $b.Dispose()
    $o
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 256
$images = foreach ($n in $sizes) { New-Icon $n }
$data = foreach ($i in $images) { $s = New-Object IO.MemoryStream; $i.Save($s, [Drawing.Imaging.ImageFormat]::Png); , $s.ToArray() }
$out = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $out
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$at = 6 + 16 * $sizes.Count
for ($k = 0; $k -lt $sizes.Count; $k++) {
    $n = [byte]($sizes[$k] % 256)
    $w.Write($n); $w.Write($n); $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$data[$k].Length); $w.Write([uint32]$at); $at += $data[$k].Length
}
foreach ($d in $data) { $w.Write([byte[]]$d) }
[IO.File]::WriteAllBytes($Salida, $out.ToArray())
"$($out.Length) bytes"

if ($Muestra) {
    $b = New-Object Drawing.Bitmap 760, 340; $g = [Drawing.Graphics]::FromImage($b)
    $g.Clear((Get-Color '#101012')); $g.FillRectangle([Drawing.Brushes]::WhiteSmoke, 0, 290, 760, 50)
    $x = 10
    foreach ($i in $images[7], $images[6], $images[5], $images[3], $images[2], $images[0]) { $g.DrawImage($i, $x, 15, $i.Width, $i.Height); if ($i.Width -lt 50) { $g.DrawImage($i, $x, 292, $i.Width, $i.Height) }; $x += $i.Width + 14 }
    if ($Anterior) { $v = New-Object Drawing.Icon $Anterior, 48, 48; $g.DrawImage($v.ToBitmap(), 640, 15); $v = New-Object Drawing.Icon $Anterior, 32, 32; $g.DrawImage($v.ToBitmap(), 700, 15) }
    $b.Save($Muestra, [Drawing.Imaging.ImageFormat]::Png)
}
