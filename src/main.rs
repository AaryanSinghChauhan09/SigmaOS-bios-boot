#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-bios-boot — manage UEFI boot entries via efibootmgr.
//!
//! usage: sigmaos-bios-boot <command>
//!   status [--verbose]
//!   create <label> <loader> [extra efibootmgr args...]
//!   delete <entry>
//!   boot-next <entry>
//!   boot-order <hex,hex,...>
//!   timeout <seconds>

use std::process::ExitCode;

use bios_boot::BiosBoot;

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-bios-boot: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-bios-boot <command>\n\
         \n\
         commands:\n\
         \x20 status [--verbose]\n\
         \x20 create <label> <loader> [extra efibootmgr args...]\n\
         \x20 delete <entry>\n\
         \x20 boot-next <entry>\n\
         \x20 boot-order <hex,hex,...>\n\
         \x20 timeout <seconds>";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let bios = BiosBoot::new();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage()
    };
    let rest = &args[1..];

    match cmd {
        "status" => {
            if rest.iter().any(|a| a == "--verbose" || a == "-v") {
                match bios.status_verbose() {
                    Ok(t) => {
                        print!("{t}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            } else {
                match bios.status() {
                    Ok(st) => {
                        if let Some(c) = &st.boot_current {
                            println!("BootCurrent: {c}");
                        }
                        if let Some(t) = st.timeout_seconds {
                            println!("Timeout: {t} seconds");
                        }
                        if !st.boot_order.is_empty() {
                            println!("BootOrder: {}", st.boot_order.join(","));
                        }
                        for e in &st.entries {
                            let star = if e.active { "*" } else { " " };
                            println!("Boot{}{} {}", e.number, star, e.label);
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            }
        }
        "create" => {
            let (Some(label), Some(loader)) = (rest.first(), rest.get(1)) else {
                usage()
            };
            let extra: Vec<String> = rest[2..].to_vec();
            match bios.create(label, loader, &extra) {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            }
        }
        "delete" => match rest.first() {
            Some(e) => match bios.delete(e) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => usage(),
        },
        "boot-next" => match rest.first() {
            Some(e) => match bios.boot_next(e) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => usage(),
        },
        "boot-order" => match rest.first() {
            Some(order) => {
                let entries: Vec<String> = order.split(',').map(|s| s.trim().to_string()).collect();
                match bios.set_boot_order(&entries) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => fail(e),
                }
            }
            None => usage(),
        },
        "timeout" => match rest.first().and_then(|s| s.parse::<u32>().ok()) {
            Some(t) => match bios.set_timeout(t) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => usage(),
        },
        _ => usage(),
    }
}
