//! `x5h` — command line front-end for the library.

use std::process::ExitCode;

use x5h::{
    build_job, pair, render_text, scan, Bitmap, Dither, JobOptions, Printer, Profile, TextOptions,
};

fn usage() -> &'static str {
    "x5h — impresora térmica X5h (Tiny Print)

USO:
  x5h scan [--secs N]                     buscar impresoras cerca
  x5h pair <MAC>                          emparejar/confiar en el dispositivo
  x5h status [opciones]                   consultar estado del dispositivo
  x5h text <texto…>   [opciones]          imprimir texto
  x5h image <fichero> [opciones]          imprimir imagen (png/jpg)
  x5h feed <n>        [opciones]          avanzar papel n pasos
  x5h raw <hex>       [opciones]          enviar bytes crudos
  x5h job <fichero>   [opciones]          enviar un job ya codificado

OPCIONES:
  --addr <MAC>       dirección Bluetooth (def. 00:00:00:04:5A:EA)
  --channel <n>      canal RFCOMM (def. 0 = autodetectar)
  --profile <k>      d1 | x5 | x6h (def. d1)
  --scale <n>        escala del texto 1..6 (def. 2)
  --dither <modo>    fs | threshold (def. fs)
  --invert           invertir la imagen
  --rotate           girar 90° el contenido
  --speed <n>        velocidad del motor (def. del perfil)
  --energy <n>       energía térmica (def. del perfil)
  --blackening <n>   nivel de negrura 1..5 (def. 3)
  --no-rle           no usar compresión RLE por línea
  --no-feed          no avanzar papel tras imprimir
  --save <png>       guardar la vista previa 1:1 en vez de imprimir
  --dry-run          volcar el job en hex por stdout, sin conectar
"
}

#[derive(Debug)]
struct Args {
    command: String,
    rest: Vec<String>,
    addr: String,
    channel: u8,
    profile: String,
    scale: u32,
    dither: String,
    invert: bool,
    rotate: bool,
    speed: Option<u8>,
    energy: Option<u16>,
    blackening: Option<u8>,
    rle: bool,
    feed: bool,
    save: Option<String>,
    dry_run: bool,
    secs: u64,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            command: String::new(),
            rest: Vec::new(),
            addr: "00:00:00:04:5A:EA".into(),
            channel: 0,
            profile: "d1".into(),
            scale: 2,
            dither: "fs".into(),
            invert: false,
            rotate: false,
            speed: None,
            energy: None,
            blackening: None,
            rle: true,
            feed: true,
            save: None,
            dry_run: false,
            secs: 8,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1).peekable();
    let mut positional = Vec::new();

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            "--addr" => args.addr = it.next().ok_or("--addr necesita valor")?,
            "--channel" => {
                args.channel = it
                    .next()
                    .ok_or("--channel necesita valor")?
                    .parse()
                    .map_err(|_| "--channel inválido")?
            }
            "--profile" => args.profile = it.next().ok_or("--profile necesita valor")?,
            "--scale" => {
                args.scale = it
                    .next()
                    .ok_or("--scale necesita valor")?
                    .parse()
                    .map_err(|_| "--scale inválido")?
            }
            "--dither" => args.dither = it.next().ok_or("--dither necesita valor")?,
            "--invert" => args.invert = true,
            "--rotate" => args.rotate = true,
            "--speed" => {
                args.speed = Some(
                    it.next()
                        .ok_or("--speed necesita valor")?
                        .parse()
                        .map_err(|_| "--speed inválido")?,
                )
            }
            "--energy" => {
                args.energy = Some(
                    it.next()
                        .ok_or("--energy necesita valor")?
                        .parse()
                        .map_err(|_| "--energy inválido")?,
                )
            }
            "--blackening" => {
                args.blackening = Some(
                    it.next()
                        .ok_or("--blackening necesita valor")?
                        .parse()
                        .map_err(|_| "--blackening inválido")?,
                )
            }
            "--no-rle" => args.rle = false,
            "--no-feed" => args.feed = false,
            "--save" => args.save = Some(it.next().ok_or("--save necesita valor")?),
            "--dry-run" => args.dry_run = true,
            "--secs" => {
                args.secs = it
                    .next()
                    .ok_or("--secs necesita valor")?
                    .parse()
                    .map_err(|_| "--secs inválido")?
            }
            other => positional.push(other.to_string()),
        }
    }

    if positional.is_empty() {
        return Err("falta el comando".into());
    }
    args.command = positional.remove(0);
    args.rest = positional;
    Ok(args)
}

fn profile_of(args: &Args) -> Profile {
    Profile::by_key(&args.profile).copied().unwrap_or(Profile::D1)
}

fn options_of(args: &Args, profile: &Profile) -> JobOptions {
    let mut options = JobOptions::for_profile(profile);
    options.rle = args.rle && profile.rle;
    options.is_text = args.command == "text";
    if let Some(speed) = args.speed {
        options.speed = speed;
    }
    if let Some(energy) = args.energy {
        options.energy = energy;
    }
    if let Some(level) = args.blackening {
        options.blackening = level;
    }
    if !args.feed {
        options.post_feed = 0;
    }
    options
}

fn bitmap_for(args: &Args, profile: &Profile) -> Result<Bitmap, String> {
    let mut bm = match args.command.as_str() {
        "text" => {
            if args.rest.is_empty() {
                return Err("falta el texto".into());
            }
            let text = args.rest.join(" ");
            let opts = TextOptions {
                scale: args.scale,
                ..TextOptions::default()
            };
            render_text(&text, profile.width, &opts)
        }
        "image" => {
            let path = args.rest.first().ok_or("falta la ruta de la imagen")?;
            let bytes = std::fs::read(path).map_err(|e| format!("no se pudo leer {path}: {e}"))?;
            Bitmap::from_image_bytes(
                &bytes,
                profile.width,
                Dither::parse(&args.dither),
                args.invert,
            )
            .map_err(|e| e.to_string())?
        }
        other => return Err(format!("comando desconocido: {other}")),
    };
    if args.rotate {
        bm = bm.rotated90();
        if bm.width > profile.width {
            bm = bm.centered(profile.width);
        }
    }
    Ok(bm)
}

fn send_job(args: &Args, profile: Profile, bytes: &[u8]) -> Result<(), String> {
    let mut printer = if args.channel == 0 {
        Printer::connect_auto(&args.addr, profile)
    } else {
        Printer::connect(&args.addr, args.channel, profile)
    }
    .map_err(|e| e.to_string())?;
    printer.set_options(options_of(args, &profile));
    printer.send(bytes).map_err(|e| e.to_string())?;
    println!(
        "enviado {} B a {} canal {}",
        bytes.len(),
        printer.address(),
        printer.channel()
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let profile = profile_of(&args);

    match args.command.as_str() {
        "scan" => {
            let found = scan(args.secs).map_err(|e| e.to_string())?;
            if found.is_empty() {
                println!("sin dispositivos (¿impresora encendida?)");
            }
            for d in found {
                println!(
                    "{:<18} {:<28} {}",
                    d.address,
                    d.name,
                    if d.is_printer { "← impresora" } else { "" }
                );
            }
        }
        "pair" => {
            let mac = args.rest.first().ok_or("falta la MAC")?;
            println!("{}", pair(mac).map_err(|e| e.to_string())?);
        }
        "status" => {
            let mut printer = if args.channel == 0 {
                Printer::connect_auto(&args.addr, profile)
            } else {
                Printer::connect(&args.addr, args.channel, profile)
            }
            .map_err(|e| e.to_string())?;
            let replies = printer.query_state().map_err(|e| e.to_string())?;
            if replies.is_empty() {
                println!("sin respuesta del dispositivo");
            }
            for reply in replies {
                println!(
                    "op={:#04X} flags={:#04X} payload={}",
                    reply.opcode,
                    reply.flags,
                    x5h::hex(&reply.payload)
                );
            }
        }
        "feed" => {
            let steps: u8 = args
                .rest
                .first()
                .map(|s| s.parse().unwrap_or(4))
                .unwrap_or(4);
            let mut printer = if args.channel == 0 {
                Printer::connect_auto(&args.addr, profile)
            } else {
                Printer::connect(&args.addr, args.channel, profile)
            }
            .map_err(|e| e.to_string())?;
            printer.feed(steps).map_err(|e| e.to_string())?;
            println!("avanzados {steps} pasos");
        }
        "raw" => {
            let hex = args.rest.join("");
            if args.dry_run {
                println!("{hex}");
                return Ok(());
            }
            let mut printer = if args.channel == 0 {
                Printer::connect_auto(&args.addr, profile)
            } else {
                Printer::connect(&args.addr, args.channel, profile)
            }
            .map_err(|e| e.to_string())?;
            let sent = printer.send_hex(&hex).map_err(|e| e.to_string())?;
            println!("enviados {sent} B");
        }
        "job" => {
            let path = args.rest.first().ok_or("falta el fichero del job")?;
            let bytes = std::fs::read(path).map_err(|e| format!("no se pudo leer {path}: {e}"))?;
            send_job(&args, profile, &bytes)?;
        }
        "text" | "image" => {
            let bm = bitmap_for(&args, &profile)?;
            if let Some(path) = &args.save {
                let png = bm.to_png(1).map_err(|e| e.to_string())?;
                std::fs::write(path, png).map_err(|e| e.to_string())?;
                println!("vista previa {}x{} guardada en {path}", bm.width, bm.height);
                return Ok(());
            }
            let options = options_of(&args, &profile);
            let job = build_job(&bm, &options, &profile);
            if args.dry_run {
                println!("{}", x5h::hex(&job));
                return Ok(());
            }
            send_job(&args, profile, &job)?;
        }
        other => return Err(format!("comando desconocido: {other}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
