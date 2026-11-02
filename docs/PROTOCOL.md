# Protocolo de la familia X5h ("Tiny Print")

Todo lo de aquí se obtuvo observando el tráfico de una GuKKK mini impresora
fotográfica (`X5h-0000`) y comparando con la implementación de referencia
[TiMini-Print](https://github.com/Dejniel/TiMini-Print).

## Descubrimiento

- Nombre anunciado: `X5h-0000`; el sufijo tras `-` es el número de serie.
- Servicio BLE anunciado: `0000af30-0000-1000-8000-00805f9b34fb`.
- Manufacturer data: `08 00` + ASCII `JLAISDK` (SDK de JieLi) y `04 00 00 00`.
- Perfil clásico: **Serial Port (0x1101)** → se puede imprimir por RFCOMM, sin
  tocar GATT.
- Canal RFCOMM: **1**.
- Clase de dispositivo: `0x0010091c`.

## Trama

```
51 78 | cmd | flags | len_lo len_hi | payload… | crc8 | FF
```

- `51 78` — prefijo fijo de la familia `tiny`.
- `cmd` — opcode (tabla abajo).
- `flags` — `0x00` en lo que envía el host; las respuestas usan `0x01`.
- `len` — longitud del payload, **little endian**.
- `crc8` — CRC-8/ATM del payload: polinomio `0x07`, init `0x00`, sin reflexión.
- `FF` — byte de cierre.

Ejemplo: negrura 3 → `51 78 A4 00 01 00 33 99 FF` (CRC de `33` = `99`).

## Opcodes

| Opcode | Payload | Significado |
|---|---|---|
| `0xA1` | `30 00` (200 dpi) / `48 00` (300 dpi) | avanzar papel |
| `0xA2` | N bytes | línea de imagen en crudo (bits empaquetados) |
| `0xA3` | `00` | consulta de estado; responde `A3 01 03 00 00 12 28 A5 FF` |
| `0xA4` | `30`+nivel (1..5) | negrura |
| `0xA6` | `05` | detener impresión |
| `0xAF` | energía u16 LE | energía térmica (p. ej. `88 13` = 5000) |
| `0xBD` | velocidad u8 (1..30) | velocidad del motor / fin de datos |
| `0xBE` | `00` imagen, `01` texto | modo |
| `0xBF` | runs RLE | línea comprimida |

## Codificación de línea

Cada fila de la imagen (384 puntos en los modelos de 384 px) se emite como una
trama `0xBF` o `0xA2`, según cuál ocupe menos:

- **RLE** (`0xBF`): secuencia de runs. Cada byte es `(color << 7) | count`, con
  `color = 1` → negro, y `count` de 1 a 127. Un run mayor se parte en trozos de
  127, y el resto se emite al final con su cuenta. Si la línea es totalmente
  blanca se emite un único run blanco; si tiene algún píxel negro, el run blanco
  final **se omite** (el resto de la línea se sobreentiende blanco).
- **Crudo** (`0xA2`): `ceil(width/8)` bytes, bit 0 = píxel más a la izquierda
  (`lsb_first = true` en esta familia).

Se usa RLE solo si su longitud es `<= ceil(width/8)`.

## Trabajo completo

```
A4 (0x30+nivel)     negrura
AF energía          (se omite si energía = 0)
BE modo
BD velocidad
[BF|A2] × alto      una trama por línea
BD velocidad        cada 200 líneas (mantiene el motor sincronizado)
BD 00               fin de datos
A1 30 00 × N        avance de papel (N = 2 por defecto)
BD 00
A3 00               consulta de estado
```

## Transporte

Payload troceado en bloques de **180 bytes** con **4 ms** de pausa entre
bloques (perfil `d1`). El perfil `x5` usa 123 B / 6 ms. El envío más rápido de
lo que la impresora consume provoca líneas corruptas o cortes.

## Estado del dispositivo

La respuesta observada a `A3` es `A3 01 03 00 00 12 28 A5 FF`, con payload
`00 12 28`. La semántica exacta de esos tres bytes no está confirmada (no hay
documentación), así que la librería los expone en crudo en lugar de inventar
significados.

## Trampas conocidas

- `bluetoothctl` de BlueZ 5.85 **no** acepta `--transport le`; para escanear BLE
  hay que usar `menu scan` → `transport le`, o una herramienta que hable GATT.
- El dispositivo es *dual-mode*: intentar conectarse por BLE con BlueZ devuelve
  `org.bluez.Error.BREDR.ProfileUnavailable`. Por RFCOMM no hay problema.
- Solo admite **un** cliente RFCOMM simultáneo.
- Si el puerto USB no enumera nada, es un cable de solo carga: la impresora está
  pensada para Bluetooth.
