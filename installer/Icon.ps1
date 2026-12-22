# Draw the three bars used by the native window and tray at each Windows icon size.
Add-Type -AssemblyName System.Drawing
$images = foreach ($size in 16,20,24,32,40,48,64,96,128,256) {
    $bitmap = [Drawing.Bitmap]::new($size,$size)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    $graphics.SmoothingMode = 'AntiAlias'
    $graphics.ScaleTransform($size/256.0,$size/256.0)
    $navy = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(23,38,55))
    $mint = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(87,225,193))
    function Draw-RoundedTile($x,$y,$width,$height,$radius,$brush) {
        $shape = [Drawing.Drawing2D.GraphicsPath]::new()
        $d = 2*$radius
        $shape.AddArc($x,$y,$d,$d,180,90)
        $shape.AddArc(($x+$width-$d),$y,$d,$d,270,90)
        $shape.AddArc(($x+$width-$d),($y+$height-$d),$d,$d,0,90)
        $shape.AddArc($x,($y+$height-$d),$d,$d,90,90)
        $shape.CloseFigure()
        $graphics.FillPath($brush,$shape)
        $shape.Dispose()
    }
    Draw-RoundedTile 2 2 252 252 54 $navy
    Draw-RoundedTile 47 53 162 36 17 $mint
    Draw-RoundedTile 47 110 122 36 17 $mint
    Draw-RoundedTile 47 167 82 36 17 $mint
    $stream = [IO.MemoryStream]::new()
    $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
    [pscustomobject]@{Size=$size; Bytes=$stream.ToArray()}
    $graphics.Dispose(); $bitmap.Dispose(); $stream.Dispose(); $navy.Dispose(); $mint.Dispose()
}
$ico = [IO.BinaryWriter]::new([IO.File]::Create("$PSScriptRoot\Cluttr.ico"))
$group = [IO.BinaryWriter]::new([IO.MemoryStream]::new())
$offset = 6 + 16*$images.Count
foreach ($writer in $ico,$group) {
    $writer.Write([uint16]0); $writer.Write([uint16]1); $writer.Write([uint16]$images.Count)
}
$id = 1
foreach ($img in $images) {
    foreach ($writer in $ico,$group) {
        $writer.Write([byte]($img.Size%256)); $writer.Write([byte]($img.Size%256))
        $writer.Write([uint16]0); $writer.Write([uint16]1); $writer.Write([uint16]32)
        $writer.Write([int]$img.Bytes.Length)
    }
    $ico.Write([int]$offset); $offset += $img.Bytes.Length
    $group.Write([uint16]$id); $id++
}
foreach ($img in $images) { $ico.Write($img.Bytes) }
$ico.Dispose()
if (-not ('CluttrResources' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class CluttrResources {
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    public static extern IntPtr BeginUpdateResource(string file, bool deleteExisting);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    public static extern bool UpdateResource(IntPtr handle, IntPtr type, IntPtr name, ushort lang, byte[] data, int length);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    public static extern bool EndUpdateResource(IntPtr handle, bool discard);
}
'@
}
$handle = [CluttrResources]::BeginUpdateResource($app,$false)
if ($handle -eq [IntPtr]::Zero) {throw 'Cannot open staged executable.'}
$discard = $true
try {
    $id = 1
    foreach ($img in $images) {
        if (![CluttrResources]::UpdateResource($handle,3,$id,0,$img.Bytes,$img.Bytes.Length)) {throw 'Cannot embed icon size.'}
        $id++
    }
    $data = $group.BaseStream.ToArray()
    if (![CluttrResources]::UpdateResource($handle,14,1,0,$data,$data.Length)) {throw 'Cannot embed icon group.'}
    $discard = $false
} finally {
    $group.Dispose()
    if (![CluttrResources]::EndUpdateResource($handle,$discard)) {throw 'Cannot finalize staged executable.'}
}
