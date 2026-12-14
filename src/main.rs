mod devices;
mod gain;
mod session;

use std::process::ExitCode;

use clap::{Arg, ArgMatches, Command, value_parser};
use devices::{Device, DeviceId};
use windows::{
    Win32::System::{
        Diagnostics::Debug::{
            FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
        },
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    core::{Error, PWSTR},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn cli() -> Command {
    let id = Arg::new("ID")
        .required(true)
        .value_parser(value_parser!(DeviceId))
        .help("Device ID shown by 'list'");
    Command::new(env!("CARGO_PKG_NAME"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .disable_help_subcommand(true)
        .subcommand(
            Command::new("list")
                .about("List paired devices, Bluetooth and A2DP status, and receive gain")
                .after_help("Connected: a Bluetooth Classic or LE connection is active.\nA2DP Source: on = active in this app, off = available, n/a = no available source interface.\nGain: A2DP input level in dB, or - if unavailable."),
        )
        .subcommand(
            Command::new("set")
                .about("Start or stop A2DP playback from a paired device")
                .arg(id.clone())
                .arg(
                    Arg::new("state")
                        .required(true)
                        .value_parser(["on", "off"])
                        .help("'on' keeps the audio connection open in the background; 'off' releases it"),
                ),
        )
        .subcommand(
            Command::new("gain")
                .about("Query or set the A2DP receive gain in dB")
                .arg(id.clone())
                .arg(Arg::new("dB")
                    .allow_negative_numbers(true)
                    .value_parser(value_parser!(f32))
                    .help("Absolute gain in dB, rounded to the nearest device step. Use 0 for unity gain"))
                .after_help("Omit dB to show the current gain, range and step. Requires an active A2DP input."),
        )
        .subcommand(
            Command::new(session::WORKER).hide(true).arg(id),
        )
}

fn format_gain(db: f32) -> String {
    if db.fract() == 0.0 {
        format!("{db:+.1} dB")
    } else {
        format!("{db:+} dB")
    }
}

fn list() -> Result<()> {
    let devices = devices::enumerate()?;
    if !devices.radio_on {
        eprintln!("Bluetooth is off or no Bluetooth adapter is available.");
    }
    let endpoints = gain::Endpoints::discover().ok();
    println!(
        "{:<14}{:<12}{:<14}{:<12}Name",
        "ID", "Connected", "A2DP Source", "Gain"
    );
    for device in devices.paired {
        let connected = if device.connected { "yes" } else { "no" };
        let source = if session::active(&device.id)? {
            "on"
        } else if device.playback.is_some() {
            "off"
        } else {
            "n/a"
        };
        let gain = endpoints
            .as_ref()
            .and_then(|inputs| inputs.current(&device).ok())
            .map_or_else(|| "-".to_owned(), format_gain);
        println!(
            "{:<14}{connected:<12}{source:<14}{gain:<12}{}",
            device.id, device.name
        );
    }
    Ok(())
}

fn gain(device: &Device, db: Option<f32>) -> Result<()> {
    let input = gain::Endpoints::discover()?.for_device(device)?;
    let level = match db {
        Some(target) => input.set(target)?,
        None => input.current()?,
    };
    println!(
        "{} ({}) Gain: {}",
        device.name,
        device.id,
        format_gain(level)
    );
    if db.is_none() {
        println!("Range: {}", input.range()?);
    }
    Ok(())
}

fn set(id: &DeviceId, state: &str) -> Result<()> {
    let stopped = state == "off" && session::stop(id)?;
    let device = match devices::lookup(id) {
        Ok(device) => device,
        Err(_) if stopped => {
            println!("{id} A2DP Source: off");
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if state == "on" {
        session::start(id)?;
    }
    println!("{} ({id}) A2DP Source: {state}", device.name);
    Ok(())
}

fn run(command: &str, args: &ArgMatches) -> Result<()> {
    let id = || args.get_one::<DeviceId>("ID").unwrap();
    match command {
        "list" => list(),
        "set" => set(id(), args.get_one::<String>("state").unwrap()),
        "gain" => gain(&devices::lookup(id())?, args.get_one::<f32>("dB").copied()),
        session::WORKER => session::hold(id()),
        _ => unreachable!(),
    }
}

fn error_message(error: &(dyn std::error::Error + 'static)) -> String {
    const ENGLISH_US: u32 = 0x0409;
    let code = if let Some(error) = error.downcast_ref::<Error>() {
        error.code().0 as u32
    } else if let Some(code) = error
        .downcast_ref::<std::io::Error>()
        .and_then(|e| e.raw_os_error())
    {
        code as u32
    } else {
        return error.to_string();
    };
    let mut buffer = [0u16; 1024];
    let len = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            None,
            code,
            ENGLISH_US,
            PWSTR(buffer.as_mut_ptr()),
            buffer.len() as u32,
            None,
        )
    };
    if len == 0 {
        return format!("Windows error 0x{code:08X}");
    }
    let message = String::from_utf16_lossy(&buffer[..len as usize]);
    format!("{} (0x{code:08X})", message.trim_end())
}

fn main() -> ExitCode {
    let matches = cli().get_matches();
    let (command, args) = matches.subcommand().unwrap();
    let result = match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        Ok(()) => {
            let result = run(command, args);
            unsafe { RoUninitialize() };
            result
        }
        Err(error) => Err(error.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", error_message(error.as_ref()));
            ExitCode::FAILURE
        }
    }
}
