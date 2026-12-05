//! Locate the owner-approved converter helper: `<exe dir>/helpers/vips`, a debug-only
//! absolute [`DEV_OVERRIDE_ENV`], or `/usr/bin/sips` on macOS. Matches official rev
//! `82415edd33928745d9b0ac1b2eccbe6755d7ee7d` (`image.ts:33-61`, `vips.js:6-28,96-98`);
//! never spawns a process. See `packaging/vips/manifest.json`.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEV_OVERRIDE_ENV: &str = "ENTE_VIPS_PATH";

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
    Bundled,
    DevOverride,
    System,
}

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
    /// Slice-10 hook: the HEIC adapter spawns this exact argv (`image.ts:33-61`).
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
    RelativeOverride {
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
    /// [`DEV_OVERRIDE_ENV`] in debug builds; `None` in release. Must be absolute.
    pub dev_override: Option<PathBuf>,
    pub os: OperatingSystem,
    pub arch: Architecture,
}

impl HostEnvironment {
    #[cfg_attr(debug_assertions, expect(clippy::disallowed_methods))] // reason: debug builds read the one documented dev override
    pub fn current() -> io::Result<Self> {
        #[cfg(debug_assertions)]
        let dev_override = env::var_os(DEV_OVERRIDE_ENV).map(PathBuf::from);
        #[cfg(not(debug_assertions))]
        let dev_override = None;
        Ok(Self {
            executable: env::current_exe()?,
            dev_override,
            os: host_os(),
            arch: host_arch(),
        })
    }
}

pub fn locate_current() -> ConverterAvailability {
    match HostEnvironment::current() {
        Ok(host) => locate(&host),
        Err(error) => ConverterAvailability::Unavailable(UnavailableReason::UnknownExecutable { error: error.kind() }),
    }
}

pub fn locate(host: &HostEnvironment) -> ConverterAvailability {
    locate_with_sips(host, Path::new(SYSTEM_SIPS))
}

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
            let Ok(bundled) = bundled_program(host) else {
                return ConverterAvailability::Unavailable(UnavailableReason::UnknownExecutable {
                    error: io::ErrorKind::InvalidInput,
                });
            };
            match check_program(&bundled, ProgramLocation::Bundled, ConverterBackend::Vips) {
                Ok(converter) => ConverterAvailability::Available(converter),
                Err(bundled_reason) => match host.dev_override.as_deref() {
                    Some(path) if !path.is_absolute() => {
                        ConverterAvailability::Unavailable(UnavailableReason::RelativeOverride {
                            path: path.to_path_buf(),
                        })
                    }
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

fn supports(os: OperatingSystem, arch: Architecture) -> bool {
    matches!(
        (os, arch),
        (OperatingSystem::Linux | OperatingSystem::Windows, Architecture::X86_64)
            | (OperatingSystem::Linux, Architecture::Aarch64)
    )
}

fn bundled_program(host: &HostEnvironment) -> Result<PathBuf, UnavailableReason> {
    let name = match host.os {
        OperatingSystem::Windows => "vips.exe",
        _ => "vips",
    };
    host.executable
        .parent()
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("helpers").join(name))
        .ok_or(UnavailableReason::UnknownExecutable {
            error: io::ErrorKind::InvalidInput,
        })
}

fn check_program(
    path: &Path,
    location: ProgramLocation,
    backend: ConverterBackend,
) -> Result<Converter, UnavailableReason> {
    let program = path.to_path_buf();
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
    if !executable_for_user(&metadata) {
        return Err(UnavailableReason::NotExecutable {
            location,
            path: program,
        });
    }
    Ok(Converter {
        backend,
        program,
        location,
    })
}

#[cfg(unix)]
fn executable_for_user(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = metadata.permissions().mode();
    if metadata.uid() == rustix::process::geteuid().as_raw() {
        mode & 0o100 != 0
    } else if metadata.gid() == rustix::process::getegid().as_raw() {
        mode & 0o010 != 0
    } else {
        mode & 0o001 != 0
    }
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
