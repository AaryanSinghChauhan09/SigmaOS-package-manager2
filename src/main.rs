#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-pkg — installed-package database inspector.
//!
//! Usage:
//!   sigmaos-pkg backend
//!   sigmaos-pkg list [FILTER] [--limit N]
//!   sigmaos-pkg info <name>
//!   sigmaos-pkg search <query> [--limit N]
//!   sigmaos-pkg orphans
//!
//! Env: SIGMAOS_PKG_BACKEND=dpkg|pacman|rpm forces a backend.

use package_manager2 as lib;
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage: sigmaos-pkg <backend|list|info|search|orphans> [args]");
    std::process::exit(2);
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-pkg: {msg}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
    }
    let backend = match lib::detect_backend() {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let rest = &args[2..];

    match args[1].as_str() {
        "backend" => {
            println!("{backend}");
            ExitCode::SUCCESS
        }
        "list" => {
            let filter = rest.iter().find(|a| !a.starts_with('-')).cloned();
            let limit = rest
                .windows(2)
                .find(|w| w[0] == "--limit")
                .and_then(|w| w[1].parse().ok())
                .unwrap_or(50);
            match lib::installed(backend) {
                Ok(pkgs) => {
                    let mut shown = 0;
                    for p in pkgs {
                        if let Some(f) = &filter {
                            if !p.name.contains(f.as_str()) {
                                continue;
                            }
                        }
                        println!("{:<40} {:<20} {}", p.name, p.version, p.arch);
                        shown += 1;
                        if shown >= limit {
                            break;
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "info" => {
            let Some(name) = rest.first() else {
                usage();
            };
            match lib::info(backend, name) {
                Ok(Some(i)) => {
                    println!("name:        {}", i.name);
                    println!("version:     {}", i.version);
                    println!("status:      {}", i.status);
                    if let Some(sz) = i.installed_size {
                        println!("size:        {} bytes", sz);
                    }
                    if !i.description.is_empty() {
                        println!("description: {}", i.description);
                    }
                    if !i.dependencies.is_empty() {
                        println!("depends:     {}", i.dependencies.join(", "));
                    }
                    ExitCode::SUCCESS
                }
                Ok(None) => fail(format!("package not installed: {name}")),
                Err(e) => fail(e),
            }
        }
        "search" => {
            let Some(query) = rest.iter().find(|a| !a.starts_with('-')) else {
                usage();
            };
            let limit = rest
                .windows(2)
                .find(|w| w[0] == "--limit")
                .and_then(|w| w[1].parse().ok())
                .unwrap_or(20);
            match lib::search(backend, query, limit) {
                Ok(hits) => {
                    for h in hits {
                        println!("{h}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "orphans" => match lib::orphans(backend) {
            Ok(list) => {
                for n in &list {
                    println!("{n}");
                }
                eprintln!("{} orphan(s) on {} backend", list.len(), backend.name());
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        _ => usage(),
    }
}
