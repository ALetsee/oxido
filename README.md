# Oxido

**Hecho en Rust** 🦀: un solo archivo de menos de 1 MB.

Graba tus partidas en Windows gastando muy poco. Solo graba: ni directos, ni cámara.

![Ventana de Oxido con las escenas, las fuentes, el mezclador de audio y los controles](ventana.png)

## Cuánto gasta

![Grabando a 1080p y 120 FPS: Oxido usa el 9 % de un núcleo, 62 MB de memoria, el 26 % del compresor de vídeo y 0,8 MB de disco; OBS, el 25 %, 309 MB, el 59 % y 588 MB](consumo.png)

OBS hace mucho más: directos, cámara, complementos. Con ajustes de compresión más ligeros también gastaría algo menos.

## Descargar

1. Baja **Instalar-Oxido.exe** de la [última versión](https://github.com/ALetsee/oxido/releases/latest).
2. Ábrelo y pulsa **Sí**. No pide permisos de administrador.
3. Windows puede avisar de "editor desconocido", porque el programa no está firmado con un certificado de pago. Pulsa **Más información** y **Ejecutar de todas formas**.

Cuando haya una versión nueva, Oxido te lo dirá al abrirlo. Si tienes una copia de cuando se llamaba Grabador, baja **Instalar-Oxido.exe** una vez; desde ahí se actualiza igual.

## Qué hace

- Hasta 1080p a 120 FPS, en 1080p, 900p, 720p o 480p.
- Graba solo el juego: con Alt+Tab la imagen se pone en negro, el sonido sigue y no sale tu escritorio.
- Escenas para el juego o la pantalla entera.
- Sonido del PC y micrófono por separado, cada uno con su volumen y su dispositivo.
- **Aislar audio**: el sonido de un solo programa en su propio canal, para grabar solo el juego si quieres.
- **2do plano**: si le das a la X mientras graba, puedes ocultarlo junto al reloj y sigue grabando.
- Cierra bien el vídeo si el disco se llena.
- Si se cierra de golpe, intenta recuperar el vídeo al volver a abrirlo.
- No se mete en el juego.

Atajos: **Ctrl+Alt+R** graba o detiene, **Ctrl+Alt+P** pausa.

## Qué necesita

- Windows 10 u 11.
- Una tarjeta gráfica que comprima vídeo. Probado solo con Windows 10 y una NVIDIA RTX 3060; con AMD o Intel puede que no funcione.

## Internet

Al abrirse mira en esta página si hay una versión nueva. No envía nada más, y se puede apagar en Ajustes.

## Compilar

Con [Rust](https://rustup.rs) instalado:

```powershell
cargo build --release
```

El programa queda en `target\release\oxido.exe`. Las pruebas se pasan con `cargo test --bins`.

## Archivos

| Archivo | Para qué |
|---|---|
| `src/main.rs`, `src/ui.rs` | Ventana y controles |
| `src/video.rs`, `src/gpu/` | Captura y compresión con la tarjeta gráfica |
| `src/audio.rs`, `src/remiendo.rs` | Sonido del PC, del micrófono y de un solo programa |
| `src/timeline.rs`, `src/mp4.rs` | Tiempos de la grabación y archivo MP4 |
| `src/gate.rs` | Cuándo se ve el juego y cuándo va en negro |
| `src/config.rs` | Ajustes y escenas |
| `src/instalar.rs`, `src/actualizar.rs` | Instalador y actualizaciones |
| `firmar.ps1` | Firma cada versión; la clave privada no está aquí |
| `examples/` | Pruebas y empaquetador del icono |
