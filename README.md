# x5h — impresora térmica mini por Bluetooth, sin la app china

Librería en **Rust** + **interfaz web** para las impresoras térmicas mini de la
familia **X5h** (las que la app propietaria *Tiny Print* maneja). Habla el
protocolo directamente por Bluetooth clásico (RFCOMM/SPP): no hace falta la app
del fabricante, ni cuenta, ni nube.

Probado contra una **GuKKK mini impresora fotográfica** que se anuncia como
`X5h-0000` (servicio BLE `0xAF30`, chip JieLi `JLAISDK`, SPP `0x1101`).

## Qué hay aquí

| Crate | Qué es |
|---|---|
| `crates/x5h` | La librería: protocolo, tramado de imágenes, tipografía 8×8, transporte RFCOMM, CLI |
| `crates/x5h-web` | Servidor HTTP (axum) que sirve la UI y expone la librería como API |
| `crates/x5h-mcp` | Servidor **MCP** por stdio: la impresora como herramientas para cualquier agente |

```
crates/x5h/src/
  protocol.rs   tramas 0x51 0x78, CRC-8/ATM, RLE, construcción del job
  bitmap.rs     raster 1 bit, umbral y Floyd–Steinberg, PNG de vista previa
  text.rs       fuente 8×8 embebida, escalado, ajuste de línea, acentos → ASCII
  transport.rs  socket AF_BLUETOOTH/BTPROTO_RFCOMM sobre libc (sin D-Bus)
  device.rs     Printer: conectar, imprimir, consultar estado, avanzar papel
  profile.rs    perfiles d1 / x5 / x6h (geometría y parámetros del motor)
```

## Compilar y usar

```bash
cargo build --release

# buscar impresoras
./target/release/x5h scan

# emparejar (una sola vez)
./target/release/x5h pair 00:00:00:04:5A:EA

# texto
./target/release/x5h text "hola desde Rust" --scale 2

# imagen (png/jpg), con tramado Floyd–Steinberg
./target/release/x5h image foto.png --blackening 4

# estado del dispositivo y avance de papel
./target/release/x5h status
./target/release/x5h feed 4

# ver los bytes que se enviarían, sin imprimir
./target/release/x5h text "hola" --dry-run
```

Interfaz web:

```bash
./target/release/x5h-web          # http://0.0.0.0:8899
```

Variables: `X5H_BIND` (por defecto `0.0.0.0:8899`), `X5H_ADDR` (MAC por defecto).

La UI tiene cuatro pestañas: **Texto** (con vista previa real de los 384
puntos), **Imagen** (subir fichero, tramado, giro, inversión), **Estado**
(consulta al dispositivo, avance de papel, ajustes de motor) y **Consola**
(registro y envío de bytes en hex).

## Servidor MCP

`crates/x5h-mcp` expone la impresora como herramientas MCP (stdio), para que
cualquier agente pueda imprimir sin escribir código:

```bash
# registrar en Hermes (escribe en el perfil activo)
printf 'Y\n' | hermes mcp add x5h --command ~/apps/x5h-rs/target/release/x5h-mcp \
  --env X5H_ADDR=00:00:00:04:5A:EA
hermes mcp test x5h
```

En cualquier otro cliente MCP (Claude Desktop, Claude Code, Cursor…):

```json
{
  "mcpServers": {
    "x5h": {
      "command": "/home/polaper/apps/x5h-rs/target/release/x5h-mcp",
      "env": { "X5H_ADDR": "00:00:00:04:5A:EA" }
    }
  }
}
```

Herramientas: `printer_scan`, `printer_connect`, `printer_disconnect`,
`printer_status`, `printer_print_text`, `printer_print_image`,
`printer_preview_text`, `printer_preview_image`, `printer_feed`,
`printer_send_hex`, `printer_info`.

Flujo típico: `printer_scan` → `printer_connect` → `printer_preview_*`
(devuelve el PNG 1:1 como contenido de imagen) → `printer_print_*`.

El servidor no imprime nada por stdout salvo los mensajes JSON-RPC, así que
puede usarse como subproceso estándar de MCP sin envoltorios.

## API HTTP

| Método y ruta | Qué hace |
|---|---|
| `GET /api/info` | estado de conexión y perfiles disponibles |
| `GET /api/scan?secs=8` | escaneo Bluetooth (`bluetoothctl`) |
| `POST /api/pair` | `{"address":"AA:BB:CC:DD:EE:FF"}` |
| `POST /api/connect` | `{"address":"…","profile":"d1","channel":0}` (0 = autodetectar) |
| `POST /api/disconnect` | cierra el enlace |
| `GET /api/status` | consulta `0xA3`, devuelve las respuestas en hex |
| `POST /api/preview?kind=text&scale=2` | cuerpo = texto; devuelve **PNG** 1:1 |
| `POST /api/preview?kind=image&dither=fs` | cuerpo = imagen; devuelve PNG |
| `POST /api/print?...` | mismos parámetros que `preview`, imprime |
| `POST /api/feed?steps=4` | avanza papel |
| `POST /api/hex` | cuerpo = hex crudo |
| `GET /api/log` | registro de operaciones |

Parámetros comunes de impresión: `scale`, `dither` (`fs`/`threshold`),
`invert`, `rotate`, `speed`, `energy`, `blackening`, `rle`, `feed`, `width`.

## Protocolo

Resumen en [docs/PROTOCOL.md](docs/PROTOCOL.md). Cada trama:

```
51 78 | cmd | flags(00) | len_lo len_hi | payload… | crc8(payload) | FF
```

Un trabajo de impresión completo, en orden:

```
A4 33            negrura 3
AF 88 13         energía 5000
BE 00            modo imagen
BD 0A            velocidad 10
BF …  / A2 …     una trama por línea (RLE si no crece, si no crudo)
BD 00            fin de datos
A1 30 00 ×2      avance de papel
BD 00
A3 00            consulta de estado
```

## Compatibilidad

- **Transporte**: RFCOMM/SPP, que es lo que usan los modelos `X5h`/`X6h`. Las
  variantes *solo BLE* (`x5` del catálogo) **no** están implementadas: haría
  falta GATT sobre BlueZ.
- El emparejamiento se hace una vez con `x5h pair` o `bluetoothctl`. La
  impresora solo admite **un cliente RFCOMM a la vez**: si la app del móvil está
  conectada, el PC no podrá entrar.
- Tras unos minutos inactiva se apaga sola; la librería reintenta la conexión
  una vez para cubrir ese caso.
- La fuente embebida es ASCII 8×8: los acentos se transliteran
  (`á→a`, `ñ→n`, `¿→?`). Para tipografía real, renderiza a imagen.

## Verificación

`cargo test` incluye dos pruebas **byte a byte** contra fixtures generados por
la implementación de referencia en Python ([TiMini-Print], cuyo trabajo de
ingeniería inversa hizo posible este driver):

```
rle_job_matches_reference_bytes ... ok
raw_job_matches_reference_bytes ... ok
```

Si el encoder cambia y estos tests siguen verdes, el flujo enviado a la
impresora es exactamente el que la app original produce.

## Licencia

[MITNC-1.0](LICENSE). El protocolo se documentó observando el tráfico de un dispositivo propio;
no se incluye código del fabricante.

[TiMini-Print]: https://github.com/Dejniel/TiMini-Print
