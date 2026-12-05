//! Locate the owner-approved image converter helper.
//!
//! Matches official rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
//! `desktop/src/main/services/image.ts:33-61` runs `vips copy` on Linux/Windows and
//! `sips -s format jpeg` on macOS; `desktop/scripts/vips.js:6-28` pins libvips `8.18.7-1`.
//! Resolution is the bundled helper next to the executable, then [`DEV_OVERRIDE_ENV`]; macOS
//! always uses `/usr/bin/sips` (`vips.js:96-98`). This module never spawns a process; the
//! slice-10 adapter owns bounded I/O and scratch (`packaging/vips/manifest.json`).

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Explicit development override for the bundled helper; production installs never need it.
pub const DEV_OVERRIDE_ENV: &str = "ENTE_VIPS_PATH";

/// System converter path on macOS (`image.ts:38-47` invokes `sips` on `PATH`).
pub const SYSTEM_SIPS: &str = "/usr/bin/sips";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperatingSystem {
    Linux,
    MacOs,
    Windows,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Architecture {
    X86_64,
    Aarch64,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConverterBackend {
    Vips,
    Sips,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgramLocation {
    /// Shipped next to the executable by the installer.
    Bundled,
    DevOverride,
    /// A program provided by the operating system (`/usr/bin/sips`).
    System,
}

/// A resolved, validated converter program. Building this type does not run the program.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Converter {
    backend: ConverterBackend,
    program: PathBuf,
    location: ProgramLocation,
}

impl Converter {
    pub fn backend(&self) -> ConverterBackend {
        self.backend
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn location(&self) -> ProgramLocation {
        self.location
    }

    /// Slice-10 hook: the HEIC adapter builds its bounded subprocess from this exact argv
    /// (`image.ts:33-61`). No process is started or reaped here.
    pub fn conversion_command(&self, input: &Path, output: &Path) -> Command {
        let mut command = Command::new(&self.program);
        match self.backend {
            ConverterBackend::Sips => {
                command
                    .arg("-s")
                    .arg("format")
                    .arg("jpeg")
                    .arg(input)
                    .arg("--out")
                    .arg(output);
            }
            ConverterBackend::Vips => {
                command.arg("copy").arg(input).arg(output);
            }
        }
        command
    }
}

/// Why no converter is available. Each variant is a distinct remediation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnavailableReason {
    UnsupportedPlatform {
        os: OperatingSystem,
        arch: Architecture,
    },
    MissingProgram {
        location: ProgramLocation,
        path: PathBuf,
    },
    NotAFile {
        location: ProgramLocation,
        path: PathBuf,
    },
    NotExecutable {
        location: ProgramLocation,
        path: PathBuf,
    },
    UnreadableProgram {
        location: ProgramLocation,
        path: PathBuf,
        error: io::ErrorKind,
    },
    UnknownExecutable {
        error: io::ErrorKind,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConverterAvailability {
    Available(Converter),
    Unavailable(UnavailableReason),
}

/// Inputs to the pure resolver; tests exercise every supported target on one machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostEnvironment {
    /// Absolute path of the running executable; the bundled helper sits in its directory.
    pub executable: PathBuf,
    /// Value of [`DEV_OVERRIDE_ENV`], if set.
    pub dev_override: Option<PathBuf>,
    pub os: OperatingSystem,
    pub arch: Architecture,
}

impl HostEnvironment {
    #[expect(clippy::disallowed_methods)] // reason: startup boundary reads the one documented dev override
    pub fn current() -> io::Result<Self> {
        Ok(Self {
            executable: env::current_exe()?,
            dev_override: env::var_os(DEV_OVERRIDE_ENV).map(PathBuf::from),
            os: host_os(),
            arch: host_arch(),
        })
    }
}

/// Resolve the converter for this process; a missing executable path is a typed reason.
pub fn locate_current() -> ConverterAvailability {
    match HostEnvironment::current() {
        Ok(host) => locate(&host),
        Err(error) => ConverterAvailability::Unavailable(UnavailableReason::UnknownExecutable { error: error.kind() }),
    }
}

pub fn locate(host: &HostEnvironment) -> ConverterAvailability {
    locate_with_sips(host, Path::new(SYSTEM_SIPS))
}

/// `sips` is a parameter so tests can exercise macOS without a macOS host.
fn locate_with_sips(host: &HostEnvironment, sips: &Path) -> ConverterAvailability {
    match host.os {
        OperatingSystem::MacOs => availability(check_program(sips, ProgramLocation::System, ConverterBackend::Sips)),
        OperatingSystem::Linux | OperatingSystem::Windows => {
            if !supports(host.os, host.arch) {
                return ConverterAvailability::Unavailable(UnavailableReason::UnsupportedPlatform {
                    os: host.os,
                    arch: host.arch,
                });
            }
            let bundled = bundled_program(host);
            match check_program(&bundled, ProgramLocation::Bundled, ConverterBackend::Vips) {
                Ok(converter) => ConverterAvailability::Available(converter),
                Err(bundled_reason) => match host.dev_override.as_deref() {
                    Some(override_path) => availability(check_program(
                        override_path,
                        ProgramLocation::DevOverride,
                        ConverterBackend::Vips,
                    )),
                    None => ConverterAvailability::Unavailable(bundled_reason),
                },
            }
        }
        OperatingSystem::Other => ConverterAvailability::Unavailable(UnavailableReason::UnsupportedPlatform {
            os: host.os,
            arch: host.arch,
        }),
    }
}

fn availability(result: Result<Converter, UnavailableReason>) -> ConverterAvailability {
    match result {
        Ok(converter) => ConverterAvailability::Available(converter),
        Err(reason) => ConverterAvailability::Unavailable(reason),
    }
}

/// The manifest pins exactly these targets; other architectures get a typed refusal.
fn supports(os: OperatingSystem, arch: Architecture) -> bool {
    matches!(
        (os, arch),
        (OperatingSystem::Linux | OperatingSystem::Windows, Architecture::X86_64)
            | (OperatingSystem::Linux, Architecture::Aarch64)
    )
}

fn bundled_program(host: &HostEnvironment) -> PathBuf {
    let name = match host.os {
        OperatingSystem::Windows => "vips.exe",
        _ => "vips",
    };
    match host.executable.parent() {
        Some(directory) => directory.join(name),
        None => PathBuf::from(name),
    }
}

fn check_program(
    path: &Path,
    location: ProgramLocation,
    backend: ConverterBackend,
) -> Result<Converter, UnavailableReason> {
    let program = absolute_program_path(path).map_err(|error| UnavailableReason::UnreadableProgram {
        location,
        path: path.to_path_buf(),
        error: error.kind(),
    })?;
    let metadata = match fs::metadata(&program) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(UnavailableReason::MissingProgram {
                location,
                path: program,
            });
        }
        Err(error) => {
            return Err(UnavailableReason::UnreadableProgram {
                location,
                path: program,
                error: error.kind(),
            });
        }
    };
    if !metadata.is_file() {
        return Err(UnavailableReason::NotAFile {
            location,
            path: program,
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(UnavailableReason::NotExecutable {
                location,
                path: program,
            });
        }
    }
    Ok(Converter {
        backend,
        program,
        location,
    })
}

/// Resolve a relative program path so validation and `Command` use the same absolute file.
fn absolute_program_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    Ok(env::current_dir()?.join(path))
}

fn host_os() -> OperatingSystem {
    #[cfg(target_os = "linux")]
    {
        OperatingSystem::Linux
    }
    #[cfg(target_os = "macos")]
    {
        OperatingSystem::MacOs
    }
    #[cfg(target_os = "windows")]
    {
        OperatingSystem::Windows
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        OperatingSystem::Other
    }
}

fn host_arch() -> Architecture {
    #[cfg(target_arch = "x86_64")]
    {
        Architecture::X86_64
    }
    #[cfg(target_arch = "aarch64")]
    {
        Architecture::Aarch64
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        Architecture::Other
    }
}

#[cfg(test)]
#[path = "converter_tests.rs"]
mod tests;
