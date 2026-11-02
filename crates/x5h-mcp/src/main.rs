//! MCP (Model Context Protocol) server for the `x5h` thermal printer driver.
//!
//! Speaks JSON-RPC 2.0 over stdio, one message per line, and exposes the
//! library as a set of tools so any MCP-capable agent can drive the printer.
//!
//! Nothing but protocol frames may go to stdout: all diagnostics use stderr.

use std::io::{self, BufRead, Write};
use std::sync::Mutex;

use base64::Engine as _;
use serde_json::{json, Value};
use x5h::{
    build_job, hex, pair, render_text, scan, Bitmap, Dither, JobOptions, Printer, Profile,
    TextOptions,
};

const SERVER_NAME: &str = "x5h-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_PROTOCOL: &str = "2024-11-05";
const DEFAULT_ADDRESS: &str = "00:00:00:04:5A:EA";

struct State {
    printer: Option<Printer>,
    address: String,
    profile: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(State {
            printer: None,
            address: std::env::var("X5H_ADDR").unwrap_or_else(|_| DEFAULT_ADDRESS.to_string()),
            profile: "d1".to_string(),
        });
    }
    f(guard.as_mut().unwrap())
}

fn profile_by_key(key: &str) -> Profile {
    Profile::by_key(key).copied().unwrap_or(Profile::D1)
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn options_from(args: &Value, profile: &Profile) -> JobOptions {
    let mut options = JobOptions::for_profile(profile);
    if let Some(rle) = arg_bool(args, "rle") {
        options.rle = rle && profile.rle;
    }
    if let Some(speed) = arg_u64(args, "speed") {
        options.speed = (speed as u8).clamp(1, 30);
    }
    if let Some(energy) = arg_u64(args, "energy") {
        options.energy = energy as u16;
    }
    if let Some(level) = arg_u64(args, "blackening") {
        options.blackening = (level as u8).clamp(1, 5);
    }
    if arg_bool(args, "feed") == Some(false) {
        options.post_feed = 0;
    }
    options
}

fn bitmap_from(args: &Value, profile: &Profile) -> Result<Bitmap, String> {
    let width = arg_u64(args, "width")
        .map(|w| (w as u16).clamp(64, profile.width))
        .unwrap_or(profile.width);
    let invert = arg_bool(args, "invert").unwrap_or(false);
    let rotate = arg_bool(args, "rotate").unwrap_or(false);
    let kind = arg_str(args, "kind").unwrap_or_else(|| "text".into());

    let mut bitmap = if kind == "image" {
        let bytes = if let Some(path) = arg_str(args, "path") {
            std::fs::read(&path).map_err(|e| format!("no se pudo leer {path}: {e}"))?
        } else if let Some(encoded) = arg_str(args, "base64") {
            base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|e| format!("base64 inválido: {e}"))?
        } else {
            return Err("falta 'path' o 'base64' para imprimir una imagen".into());
        };
        Bitmap::from_image_bytes(
            &bytes,
            width,
            Dither::parse(&arg_str(args, "dither").unwrap_or_else(|| "fs".into())),
            invert,
        )
        .map_err(|e| e.to_string())?
    } else {
        let text = arg_str(args, "text").ok_or("falta 'text'")?;
        if text.trim().is_empty() {
            return Err("el texto está vacío".into());
        }
        let opts = TextOptions {
            scale: arg_u64(args, "scale").unwrap_or(2).clamp(1, 6) as u32,
            invert,
            ..TextOptions::default()
        };
        render_text(&text, width, &opts)
    };

    if rotate {
        bitmap = bitmap.rotated90();
        if bitmap.width > profile.width {
            bitmap = bitmap.centered(profile.width);
        }
    }
    Ok(bitmap)
}

fn summary(bitmap: &Bitmap, job_len: usize, sent: bool) -> String {
    let height_mm = f64::from(bitmap.height) / 200.0 * 25.4;
    json!({
        "ok": true,
        "printed": sent,
        "width_px": bitmap.width,
        "height_px": bitmap.height,
        "height_mm": (height_mm * 10.0).round() / 10.0,
        "job_bytes": job_len,
    })
    .to_string()
}

fn image_content(bitmap: &Bitmap) -> Result<Value, String> {
    let png = bitmap.to_png(2).map_err(|e| e.to_string())?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
    Ok(json!({ "type": "image", "data": encoded, "mimeType": "image/png" }))
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": format!("error: {}", message.into()) }],
        "isError": true
    })
}

fn tool_ok(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }] })
}

fn require_printer<T>(f: impl FnOnce(&mut Printer) -> Result<T, String>) -> Result<T, String> {
    with_state(|state| match state.printer.as_mut() {
        Some(printer) => f(printer),
        None => Err("no hay impresora conectada: llama antes a printer_connect".into()),
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "printer_scan",
            "description": "Escanea dispositivos Bluetooth cercanos y marca los que parecen impresoras X5h/Tiny Print.",
            "inputSchema": {
                "type": "object",
                "properties": { "seconds": { "type": "integer", "minimum": 3, "maximum": 30, "description": "duración del escaneo (por defecto 8)" } }
            }
        },
        {
            "name": "printer_connect",
            "description": "Empareja y conecta con la impresora por RFCOMM. Si el dispositivo no está emparejado, lo empareja antes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "string", "description": "MAC tipo AA:BB:CC:DD:EE:FF (por defecto la de X5H_ADDR)" },
                    "profile": { "type": "string", "enum": ["d1", "x5", "x6h"], "description": "perfil del modelo (por defecto d1)" },
                    "channel": { "type": "integer", "description": "canal RFCOMM; 0 o ausente = autodetectar" },
                    "pair": { "type": "boolean", "description": "emparejar antes de conectar (por defecto false)" }
                }
            }
        },
        {
            "name": "printer_disconnect",
            "description": "Cierra el enlace Bluetooth con la impresora.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "printer_status",
            "description": "Consulta el estado del dispositivo (opcode 0xA3) y devuelve las respuestas en hexadecimal.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "printer_print_text",
            "description": "Renderiza texto con la fuente 8x8 y lo imprime. Devuelve tamaño en píxeles y bytes enviados.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "texto a imprimir; admite saltos de línea" },
                    "scale": { "type": "integer", "minimum": 1, "maximum": 6, "description": "escala del glifo (por defecto 2)" },
                    "blackening": { "type": "integer", "minimum": 1, "maximum": 5, "description": "negrura, 3 por defecto" },
                    "speed": { "type": "integer", "minimum": 1, "maximum": 30 },
                    "invert": { "type": "boolean" },
                    "feed": { "type": "boolean", "description": "avanzar papel al terminar (por defecto true)" }
                },
                "required": ["text"]
            }
        },
        {
            "name": "printer_print_image",
            "description": "Imprime una imagen PNG/JPEG (ruta local o base64) a 384 puntos, con tramado Floyd-Steinberg o umbral.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "ruta absoluta del fichero de imagen" },
                    "base64": { "type": "string", "description": "imagen codificada en base64 (alternativa a path)" },
                    "dither": { "type": "string", "enum": ["fs", "threshold"], "description": "fs = Floyd-Steinberg (fotos), threshold = umbral (gráficos)" },
                    "blackening": { "type": "integer", "minimum": 1, "maximum": 5 },
                    "speed": { "type": "integer", "minimum": 1, "maximum": 30 },
                    "rotate": { "type": "boolean" },
                    "invert": { "type": "boolean" },
                    "width": { "type": "integer", "description": "ancho en puntos (máx. 384)" },
                    "feed": { "type": "boolean" }
                }
            }
        },
        {
            "name": "printer_preview_text",
            "description": "Devuelve el PNG 1:1 que se imprimiría para un texto, sin imprimir. Permite revisar antes de gastar papel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "scale": { "type": "integer", "minimum": 1, "maximum": 6 },
                    "invert": { "type": "boolean" },
                    "width": { "type": "integer" }
                },
                "required": ["text"]
            }
        },
        {
            "name": "printer_preview_image",
            "description": "Devuelve el PNG 1:1 tramado que se imprimiría para una imagen, sin imprimir.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "base64": { "type": "string" },
                    "dither": { "type": "string", "enum": ["fs", "threshold"] },
                    "rotate": { "type": "boolean" },
                    "invert": { "type": "boolean" },
                    "width": { "type": "integer" }
                }
            }
        },
        {
            "name": "printer_feed",
            "description": "Avanza papel (opcode 0xA1) sin imprimir nada.",
            "inputSchema": {
                "type": "object",
                "properties": { "steps": { "type": "integer", "minimum": 1, "maximum": 20, "description": "pasos de avance, 4 por defecto" } }
            }
        },
        {
            "name": "printer_send_hex",
            "description": "Envía bytes crudos en hexadecimal por RFCOMM. Útil para depurar el protocolo.",
            "inputSchema": {
                "type": "object",
                "properties": { "hex": { "type": "string", "description": "p. ej. 5178a30001000000ff" } },
                "required": ["hex"]
            }
        },
        {
            "name": "printer_info",
            "description": "Estado de la conexión, dirección, perfil activo y perfiles disponibles.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn call_tool(name: &str, args: &Value) -> Value {
    match name {
        "printer_scan" => {
            let seconds = arg_u64(args, "seconds").unwrap_or(8);
            match scan(seconds) {
                Ok(devices) => {
                    let list: Vec<Value> = devices
                        .iter()
                        .map(|d| {
                            json!({ "address": d.address, "name": d.name, "is_printer": d.is_printer })
                        })
                        .collect();
                    tool_ok(
                        json!({ "ok": true, "count": list.len(), "devices": list }).to_string(),
                    )
                }
                Err(e) => tool_error(e.to_string()),
            }
        }
        "printer_connect" => {
            let address = arg_str(args, "address").unwrap_or_else(|| {
                with_state(|state| state.address.clone())
            });
            let profile_key = arg_str(args, "profile").unwrap_or_else(|| "d1".into());
            let profile = profile_by_key(&profile_key);
            let channel = arg_u64(args, "channel").unwrap_or(0) as u8;

            if arg_bool(args, "pair").unwrap_or(false) {
                if let Err(e) = pair(&address) {
                    eprintln!("[x5h-mcp] aviso de emparejamiento: {e}");
                }
            }

            with_state(|state| state.printer = None);
            std::thread::sleep(std::time::Duration::from_millis(250));

            let connected = if channel == 0 {
                Printer::connect_auto(&address, profile)
            } else {
                Printer::connect(&address, channel, profile)
            };

            match connected {
                Ok(printer) => {
                    let used = printer.channel();
                    let summary = json!({
                        "ok": true,
                        "address": address,
                        "channel": used,
                        "profile": profile.key,
                        "profile_name": profile.name,
                        "width_px": profile.width,
                    });
                    with_state(|state| {
                        state.address = address;
                        state.profile = profile.key.to_string();
                        state.printer = Some(printer);
                    });
                    tool_ok(summary.to_string())
                }
                Err(e) => tool_error(format!(
                    "{e}. Comprueba que está encendida, con papel y sin la app del móvil conectada"
                )),
            }
        }
        "printer_disconnect" => {
            let had = with_state(|state| state.printer.take().is_some());
            tool_ok(json!({ "ok": true, "was_connected": had }).to_string())
        }
        "printer_status" => match require_printer(|printer| {
            printer.query_state().map_err(|e| e.to_string())
        }) {
            Ok(replies) => {
                let list: Vec<Value> = replies
                    .iter()
                    .map(|r| json!({ "opcode": r.opcode, "flags": r.flags, "payload_hex": hex(&r.payload) }))
                    .collect();
                tool_ok(json!({ "ok": true, "replies": list }).to_string())
            }
            Err(e) => tool_error(e),
        },
        "printer_print_text" | "printer_print_image" => {
            let profile_key = with_state(|state| state.profile.clone());
            let profile = profile_by_key(&profile_key);
            let mut args = args.clone();
            args["kind"] = json!(if name.ends_with("image") { "image" } else { "text" });
            let bitmap = match bitmap_from(&args, &profile) {
                Ok(bitmap) => bitmap,
                Err(e) => return tool_error(e),
            };
            let options = options_from(&args, &profile);
            let job = build_job(&bitmap, &options, &profile);
            match require_printer(|printer| {
                printer.set_options(options.clone());
                printer.send(&job).map_err(|e| e.to_string())
            }) {
                Ok(_) => tool_ok(summary(&bitmap, job.len(), true)),
                Err(e) => tool_error(e),
            }
        }
        "printer_preview_text" | "printer_preview_image" => {
            let profile_key = with_state(|state| state.profile.clone());
            let profile = profile_by_key(&profile_key);
            let mut args = args.clone();
            args["kind"] = json!(if name.ends_with("image") { "image" } else { "text" });
            let bitmap = match bitmap_from(&args, &profile) {
                Ok(bitmap) => bitmap,
                Err(e) => return tool_error(e),
            };
            match image_content(&bitmap) {
                Ok(image) => json!({
                    "content": [
                        { "type": "text", "text": summary(&bitmap, 0, false) },
                        image
                    ]
                }),
                Err(e) => tool_error(e),
            }
        }
        "printer_feed" => {
            let steps = arg_u64(args, "steps").unwrap_or(4) as u8;
            match require_printer(|printer| printer.feed(steps).map_err(|e| e.to_string())) {
                Ok(()) => tool_ok(json!({ "ok": true, "steps": steps }).to_string()),
                Err(e) => tool_error(e),
            }
        }
        "printer_send_hex" => {
            let Some(bytes) = arg_str(args, "hex") else {
                return tool_error("falta 'hex'");
            };
            match require_printer(|printer| printer.send_hex(&bytes).map_err(|e| e.to_string())) {
                Ok(sent) => tool_ok(json!({ "ok": true, "sent": sent }).to_string()),
                Err(e) => tool_error(e),
            }
        }
        "printer_info" => with_state(|state| {
            let connected = state
                .printer
                .as_ref()
                .map(|p| json!({ "channel": p.channel(), "address": p.address() }));
            tool_ok(
                json!({
                    "ok": true,
                    "connected": connected.is_some(),
                    "connection": connected,
                    "configured_address": state.address,
                    "profile": state.profile,
                    "profiles": Profile::ALL.iter().map(|p| json!({
                        "key": p.key, "name": p.name, "width": p.width,
                        "dpi": p.dpi, "speed": p.speed, "energy": p.energy, "rle": p.rle
                    })).collect::<Vec<_>>(),
                })
                .to_string(),
            )
        }),
        other => tool_error(format!("herramienta desconocida: {other}")),
    }
}

fn handle(request: &Value) -> Option<Value> {
    let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
    let id = request.get("id").cloned();

    // Notifications carry no id and expect no answer.
    let is_notification = id.is_none();
    if is_notification {
        return None;
    }
    let id = id.unwrap();

    let result = match method {
        "initialize" => {
            let requested = request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL);
            Some(json!({
                "protocolVersion": requested,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                "instructions": "Impresora térmica X5h por Bluetooth. Flujo típico: printer_scan → printer_connect → printer_preview_text/printer_preview_image → printer_print_text/printer_print_image."
            }))
        }
        "ping" => Some(json!({})),
        "tools/list" => Some(json!({ "tools": tools() })),
        "tools/call" => {
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(call_tool(&name, &args))
        }
        other => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("método no soportado: {other}") }
            }))
        }
    };

    result.map(|result| json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn main() {
    eprintln!("[{SERVER_NAME}] v{SERVER_VERSION} listo (stdio)");
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(line) {
            Ok(request) => handle(&request),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("JSON inválido: {e}") }
            })),
        };
        if let Some(response) = response {
            let _ = writeln!(stdout, "{}", serde_json::to_string(&response).unwrap());
            let _ = stdout.flush();
        }
    }
}
