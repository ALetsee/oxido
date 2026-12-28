# Firma una versión para publicarla.
#   firmar.ps1 -Exe Instalar-Oxido.exe -Version 0.5.0 -Salida version.txt
#   firmar.ps1 -Crear        (una sola vez: crea la clave y clave_publica.txt)
# La clave privada NO se comparte ni se sube: quien la tenga puede mandar actualizaciones.
param([switch]$Crear, [string]$Exe, [string]$Version, [string]$Salida, [string]$Clave = "$env:USERPROFILE\.oxido\firma.key")
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Core
function ConvertTo-Hex($b) { -join ($b | ForEach-Object { $_.ToString('x2') }) }
$privada = [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob
if ($Crear) {
    if (Test-Path $Clave) { throw "Ya hay una clave en $Clave; no se cambia: las copias instaladas dejarían de actualizarse." }
    $o = New-Object Security.Cryptography.CngKeyCreationParameters
    $o.ExportPolicy = 'AllowPlaintextExport'
    $k = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256, [NullString]::Value, $o)
    New-Item -ItemType Directory -Force (Split-Path $Clave) | Out-Null
    [IO.File]::WriteAllBytes($Clave, $k.Export($privada))
    # Solo la puede leer este usuario.
    icacls $Clave /inheritance:r /grant:r "$($env:USERNAME):F" | Out-Null
    $pub = $k.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    [IO.File]::WriteAllText("$PSScriptRoot\clave_publica.txt", (ConvertTo-Hex $pub[8..71]))
    'Clave creada'
    return
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw 'La versión debe ser como 0.5.0' }
$sha = [Security.Cryptography.SHA256]::Create()
$h = ConvertTo-Hex $sha.ComputeHash([IO.File]::ReadAllBytes($Exe))
$d = New-Object Security.Cryptography.ECDsaCng ([Security.Cryptography.CngKey]::Import([IO.File]::ReadAllBytes($Clave), $privada))
# Las copias nuevas leen la segunda firma, así que la primera línea (de cuando se llamaba Grabador) no se quita.
$f = foreach ($n in 'Grabador', 'Oxido') { ConvertTo-Hex $d.SignHash($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes("$n $Version $h"))) }
[IO.File]::WriteAllText($Salida, "$Version`n$h`n$($f -join "`n")`n")
"Firmada $Version"
