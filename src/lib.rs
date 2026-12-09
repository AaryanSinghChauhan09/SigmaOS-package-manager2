#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-package-manager2: installed-package database inspector.
//!
//! Auto-detects the host package backend — dpkg/apt (Debian family),
//! pacman (Arch family), or rpm (RPM family) — and exposes uniform
//! queries: installed inventory, per-package metadata, search, and
//! orphan detection. Mirrors what `dpkg-query`, `pacman -Q`, and
//! `rpm -qa` report, normalized.

use std::fmt;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Dpkg,
    Pacman,
    Rpm,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dpkg => "dpkg",
            Self::Pacman => "pacman",
            Self::Rpm => "rpm",
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub arch: String,
    /// Install reason where the backend exposes it (`manual`/`dependency`).
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageInfo {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub description: String,
    pub installed_size: Option<u64>,
    pub dependencies: Vec<String>,
    pub status: String,
}

#[derive(Debug)]
pub enum Error {
    /// No supported package backend found on PATH.
    NoBackend,
    /// Backend command failed or is absent.
    Backend {
        backend: Backend,
        detail: String,
    },
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBackend => write!(f, "no supported package backend (dpkg/pacman/rpm)"),
            Self::Backend { backend, detail } => write!(f, "{backend}: {detail}"),
            Self::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// Detect the package backend by probing PATH in priority order.
/// Env `SIGMAOS_PKG_BACKEND` forces one (`dpkg|pacman|rpm`).
pub fn detect_backend() -> Result<Backend, Error> {
    if let Ok(forced) = std::env::var("SIGMAOS_PKG_BACKEND") {
        return match forced.as_str() {
            "dpkg" => Ok(Backend::Dpkg),
            "pacman" => Ok(Backend::Pacman),
            "rpm" => Ok(Backend::Rpm),
            other => Err(Error::Backend {
                backend: Backend::Dpkg,
                detail: format!("unknown SIGMAOS_PKG_BACKEND={other}"),
            }),
        };
    }
    for (bin, backend) in [
        ("dpkg-query", Backend::Dpkg),
        ("pacman", Backend::Pacman),
        ("rpm", Backend::Rpm),
    ] {
        if Command::new(bin).arg("--version").output().is_ok() {
            return Ok(backend);
        }
    }
    Err(Error::NoBackend)
}

fn run(backend: Backend, args: &[&str]) -> Result<String, Error> {
    let prog = match backend {
        Backend::Dpkg => "dpkg-query",
        Backend::Pacman => "pacman",
        Backend::Rpm => "rpm",
    };
    let out = Command::new(prog).args(args).output().map_err(Error::Io)?;
    if !out.status.success() {
        return Err(Error::Backend {
            backend,
            detail: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// List installed packages. dpkg: name<TAB>version<TAB>arch;
/// pacman: `name version`; rpm: `name-version-release.arch`.
pub fn installed(backend: Backend) -> Result<Vec<Package>, Error> {
    let raw = match backend {
        Backend::Dpkg => run(
            backend,
            &["-W", "-f=${Package}\t${Version}\t${Architecture}\n"],
        )?,
        Backend::Pacman => run(backend, &["-Q"])?,
        Backend::Rpm => run(
            backend,
            &["-qa", "--qf", "%{NAME}\t%{VERSION}-%{RELEASE}\t%{ARCH}\n"],
        )?,
    };
    Ok(parse_installed(backend, &raw))
}

/// Pure parser — separated for deterministic tests.
pub fn parse_installed(backend: Backend, raw: &str) -> Vec<Package> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match backend {
            Backend::Dpkg => {
                let mut f = line.splitn(3, '\t');
                if let (Some(name), Some(version), Some(arch)) = (f.next(), f.next(), f.next()) {
                    out.push(Package {
                        name: name.to_string(),
                        version: version.to_string(),
                        arch: arch.to_string(),
                        reason: None,
                    });
                }
            }
            Backend::Pacman => {
                // `linux 7.0.0-43` or `linux-firmware 2025xxxx-1`
                if let Some((name, rest)) = line.split_once(' ') {
                    // version is the last whitespace-separated token
                    if let Some((version, arch)) = rest.rsplit_once(' ') {
                        out.push(Package {
                            name: name.to_string(),
                            version: version.to_string(),
                            arch: arch.to_string(),
                            reason: None,
                        });
                    } else {
                        out.push(Package {
                            name: name.to_string(),
                            version: rest.to_string(),
                            arch: String::new(),
                            reason: None,
                        });
                    }
                }
            }
            Backend::Rpm => {
                let mut f = line.splitn(3, '\t');
                if let (Some(name), Some(version), Some(arch)) = (f.next(), f.next(), f.next()) {
                    out.push(Package {
                        name: name.to_string(),
                        version: version.to_string(),
                        arch: arch.to_string(),
                        reason: None,
                    });
                }
            }
        }
    }
    out
}

/// Package metadata. Returns `None` when the package is not installed.
pub fn info(backend: Backend, name: &str) -> Result<Option<PackageInfo>, Error> {
    match backend {
        Backend::Dpkg => {
            let out = run(
                backend,
                &[
                    "-W",
                    "-f=${Package}\n${Version}\n${Architecture}\n${Installed-Size}\n${Status}\n${Description}\n${Depends}\n",
                    name,
                ],
            );
            match out {
                Ok(s) => Ok(Some(parse_dpkg_info(&s))),
                Err(Error::Backend { .. }) => Ok(None),
                Err(e) => Err(e),
            }
        }
        Backend::Pacman => {
            let out = run(backend, &["-Qi", name]);
            match out {
                Ok(s) => Ok(Some(parse_pacman_info(&s))),
                Err(Error::Backend { .. }) => Ok(None),
                Err(e) => Err(e),
            }
        }
        Backend::Rpm => {
            let out = run(backend, &["-qi", name]);
            match out {
                Ok(s) => Ok(Some(parse_rpm_info(&s))),
                Err(Error::Backend { .. }) => Ok(None),
                Err(e) => Err(e),
            }
        }
    }
}

fn parse_dpkg_info(s: &str) -> PackageInfo {
    // Fields arrive in the order requested, Description/Depends may be
    // multi-line; take the first line of each field region heuristically:
    // first 5 lines are scalar fields; rest is description+depends.
    let mut lines = s.lines();
    let name = lines.next().unwrap_or("").to_string();
    let version = lines.next().unwrap_or("").to_string();
    let arch = lines.next().unwrap_or("").to_string();
    let size_kb: Option<u64> = lines.next().and_then(|l| l.trim().parse().ok());
    let status = lines.next().unwrap_or("").to_string();
    let mut description = String::new();
    let mut dependencies = Vec::new();
    let mut in_depends = false;
    for l in lines {
        if let Some(rest) = l.strip_prefix("Depends: ") {
            in_depends = true;
            dependencies.extend(rest.split(',').map(|d| d.trim().to_string()));
        } else if in_depends {
            // continuation lines of Depends field are indented
            if l.starts_with(' ') || l.starts_with('\t') {
                dependencies.extend(l.split(',').map(|d| d.trim().to_string()));
            } else {
                in_depends = false;
                if description.is_empty() {
                    description = l.to_string();
                }
            }
        } else if description.is_empty() && !l.trim().is_empty() {
            description = l.to_string();
        }
    }
    PackageInfo {
        name,
        version,
        arch,
        description,
        installed_size: size_kb.map(|k| k * 1024),
        dependencies,
        status,
    }
}

fn parse_pacman_info(s: &str) -> PackageInfo {
    let mut info = PackageInfo::default();
    let mut in_desc = false;
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("Name            : ") {
            info.name = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Version         : ") {
            info.version = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Installed Size  : ") {
            info.installed_size = parse_size(v.trim());
        } else if let Some(v) = line.strip_prefix("Depends On      : ") {
            info.dependencies = v
                .split_whitespace()
                .map(|d| {
                    // Strip version constraints (`foo>=1.0`) and
                    // arch/profile qualifiers so the bare name remains.
                    let end = d
                        .find(|c: char| matches!(c, '(' | '[' | ':' | '<' | '>' | '=' | '~' | '^'))
                        .unwrap_or(d.len());
                    d[..end].trim_end_matches([')', ']']).to_string()
                })
                .filter(|d| !d.is_empty())
                .collect();
        } else if let Some(v) = line.strip_prefix("Description     : ") {
            info.description = v.trim().to_string();
            in_desc = true;
        } else if in_desc && !line.starts_with(' ') && line.contains(':') {
            in_desc = false;
        } else if in_desc && !line.trim().is_empty() {
            if !info.description.is_empty() {
                info.description.push(' ');
            }
            info.description.push_str(line.trim());
        }
    }
    info.status = "installed".to_string();
    info
}

fn parse_rpm_info(s: &str) -> PackageInfo {
    let mut info = PackageInfo::default();
    let mut in_desc = false;
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("Name        : ") {
            info.name = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Version     : ") {
            info.version = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Size        : ") {
            info.installed_size = parse_rpm_size(v.trim());
        } else if let Some(v) = line.strip_prefix("Requires    : ") {
            // rpm Requires entries are comma-separated and may carry
            // versioned relations (`foo >= 1.0`) — keep only the name.
            info.dependencies = v
                .split(',')
                .filter_map(|d| d.split_whitespace().next())
                .map(|d| d.to_string())
                .filter(|d| !d.is_empty())
                .collect();
        } else if let Some(v) = line.strip_prefix("Description : ") {
            info.description = v.trim().to_string();
            in_desc = true;
        } else if in_desc && !line.trim().is_empty() {
            if !info.description.is_empty() {
                info.description.push(' ');
            }
            info.description.push_str(line.trim());
        }
    }
    info.status = "installed".to_string();
    info
}

/// Parse human sizes like `12.5 MiB`, `340 KiB`, `1.2 GiB` to bytes.
fn parse_size(s: &str) -> Option<u64> {
    let (num, unit) = s.split_once(' ')?;
    let n: f64 = num.trim().parse().ok()?;
    let mult = match unit.trim() {
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024f64.powi(4),
        "B" => 1.0,
        _ => return None,
    };
    Some((n * mult) as u64)
}

fn parse_rpm_size(s: &str) -> Option<u64> {
    // rpm -qi Size is bytes already, possibly with commas.
    s.replace(',', "").trim().parse().ok()
}

/// Search package names/descriptions. `limit` caps results.
/// dpkg uses `apt-cache search`, pacman `pacman -Ss`, rpm falls back to
/// substring-matching the installed database (no local repo index).
pub fn search(backend: Backend, query: &str, limit: usize) -> Result<Vec<String>, Error> {
    match backend {
        Backend::Dpkg => {
            let prog = "apt-cache";
            let out = Command::new(prog)
                .args(["search", query])
                .output()
                .map_err(Error::Io)?;
            if !out.status.success() {
                return Err(Error::Backend {
                    backend,
                    detail: String::from_utf8_lossy(&out.stderr).trim().to_string(),
                });
            }
            Ok(String::from_utf8_lossy(&out.stdout)
                .lines()
                .take(limit)
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect())
        }
        Backend::Pacman => {
            let out = run(backend, &["-Ss", query])?;
            // `repo/name version` header lines followed by indented desc.
            Ok(out
                .lines()
                .filter(|l| !l.starts_with(' ') && !l.starts_with('\t'))
                .take(limit)
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect())
        }
        Backend::Rpm => {
            let pkgs = installed(backend)?;
            let q = query.to_lowercase();
            Ok(pkgs
                .into_iter()
                .filter(|p| p.name.to_lowercase().contains(&q))
                .take(limit)
                .map(|p| format!("{}-{}", p.name, p.version))
                .collect())
        }
    }
}

/// Packages installed as dependencies only (auto-removable candidates).
/// dpkg: no `apt-mark` manual flag is hard; approximate via packages
/// whose name appears in no other package's Depends — too expensive, so
/// we expose backend-native orphans instead:
/// - pacman: `pacman -Qtdq` (deps not required by any sync package)
/// - dpkg: `dpkg-query -W -f='${binary:Package}\t${db:Status-Abbrev}\n'`
///   filtered to `rc` config-only remnants isn't an orphan list; apt
///   exposes `apt-get -s autoremove`. We use `apt-mark showauto` minus
///   manual-needed approximation: report packages in `showauto` whose
///   name isn't referenced — keep it simple and honest:
///   dpkg returns empty with a note via CLI; pacman/rpm return real lists.
pub fn orphans(backend: Backend) -> Result<Vec<String>, Error> {
    match backend {
        Backend::Pacman => {
            let out = run(backend, &["-Qtdq"])?;
            Ok(out
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect())
        }
        Backend::Dpkg => {
            // Config-only remnants (status `rc`): installed-then-removed
            // packages leaving /etc files behind — `dpkg --audit` target.
            let out = run(
                backend,
                &["-W", "-f=${binary:Package}\t${db:Status-Abbrev}\n"],
            )?;
            Ok(out
                .lines()
                .filter_map(|l| {
                    let mut f = l.split('\t');
                    let name = f.next()?;
                    let status = f.next()?;
                    // rc = removed but config remains
                    (status.starts_with("rc")).then(|| name.to_string())
                })
                .collect())
        }
        Backend::Rpm => {
            // Leaf packages: installed but required by nothing else.
            let out = run(backend, &["-qa", "--qf", "%{NAME}\n"])?;
            let names: Vec<String> = out.lines().map(|l| l.trim().to_string()).collect();
            let mut required = std::collections::BTreeSet::new();
            for n in &names {
                if let Ok(deps) = run(backend, &["-q", "--qf", "%{NAME} %{REQUIRENAME}\n", n]) {
                    for line in deps.lines() {
                        if let Some((_, req)) = line.split_once(' ') {
                            for r in req.split(',') {
                                let r = r.trim();
                                if !r.is_empty() {
                                    required.insert(r.to_string());
                                }
                            }
                        }
                    }
                }
            }
            Ok(names
                .into_iter()
                .filter(|n| !required.contains(n))
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dpkg_installed() {
        let raw = "bash\t5.2.15-2\tamd64\ncoreutils\t9.4-1\tamd64\n";
        let pkgs = parse_installed(Backend::Dpkg, raw);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "bash");
        assert_eq!(pkgs[0].version, "5.2.15-2");
        assert_eq!(pkgs[0].arch, "amd64");
    }

    #[test]
    fn parse_pacman_installed() {
        let raw = "linux 7.0.0-43 [installed]\nfoo 1.2.3-4 extra\n";
        let pkgs = parse_installed(Backend::Pacman, raw);
        // pacman -Q prints `name version` only (arch via -ii); our parser
        // handles both shapes.
        assert_eq!(pkgs[0].name, "linux");
        assert_eq!(pkgs[0].version, "7.0.0-43");
    }

    #[test]
    fn parse_rpm_installed() {
        let raw = "bash\t5.2.15-2.el9\tx86_64\n";
        let pkgs = parse_installed(Backend::Rpm, raw);
        assert_eq!(pkgs[0].name, "bash");
        assert_eq!(pkgs[0].arch, "x86_64");
    }

    #[test]
    fn parse_pacman_info_fields() {
        let s = "Name            : bash\nVersion         : 5.2.15-2\nInstalled Size  : 1.2 MiB\nDepends On      : readline ncurses\nDescription     : The GNU Bourne Again shell\n";
        let i = parse_pacman_info(s);
        assert_eq!(i.name, "bash");
        assert_eq!(i.version, "5.2.15-2");
        assert_eq!(i.installed_size, Some(1258291));
        assert_eq!(i.dependencies, vec!["readline", "ncurses"]);
    }

    #[test]
    fn parse_pacman_info_strips_dep_versions() {
        let s = "Name            : app\nVersion         : 1.0\nDepends On      : foo>=1.0 bar:any baz [stable]\nDescription     : x\n";
        let i = parse_pacman_info(s);
        assert_eq!(i.dependencies, vec!["foo", "bar", "baz"]);
    }

    #[test]
    fn parse_rpm_info_keeps_only_req_names() {
        let s = "Name        : app\nVersion     : 1.0\nRequires    : foo >= 1.0, bar, baz < 2.0\nDescription : x\n";
        let i = parse_rpm_info(s);
        assert_eq!(i.dependencies, vec!["foo", "bar", "baz"]);
    }

    #[test]
    fn parse_size_units() {
        assert_eq!(parse_size("1 KiB"), Some(1024));
        assert_eq!(parse_size("2 MiB"), Some(2 * 1024 * 1024));
        assert_eq!(parse_size("1 GiB"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_size("bogus"), None);
    }
}
