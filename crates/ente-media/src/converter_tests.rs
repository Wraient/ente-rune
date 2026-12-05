use super::*;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().expect("program parent")).expect("mkdir helpers");
    fs::write(path, b"#!/bin/sh\nexit 0\n").expect("write executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod executable");
}

#[cfg(not(unix))]
fn make_executable(path: &Path) {
    fs::create_dir_all(path.parent().expect("program parent")).expect("mkdir helpers");
    fs::write(path, b"converter").expect("write executable");
}

fn host(directory: &Path, os: OperatingSystem, arch: Architecture) -> HostEnvironment {
    HostEnvironment {
        executable: directory.join("ente-desktop"),
        dev_override: None,
        os,
        arch,
    }
}

fn bundled_path(directory: &Path, os: OperatingSystem) -> PathBuf {
    let name = if os == OperatingSystem::Windows {
        "vips.exe"
    } else {
        "vips"
    };
    directory.join("helpers").join(name)
}

fn available(availability: ConverterAvailability) -> Converter {
    match availability {
        ConverterAvailability::Available(converter) => converter,
        ConverterAvailability::Unavailable(reason) => panic!("expected an available converter: {reason:?}"),
    }
}

fn unavailable(availability: ConverterAvailability) -> UnavailableReason {
    match availability {
        ConverterAvailability::Available(converter) => {
            panic!("expected an unavailable converter, got {converter:?}")
        }
        ConverterAvailability::Unavailable(reason) => reason,
    }
}

#[test]
fn bundled_helper_next_to_the_executable_is_available() {
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Linux);
    make_executable(&program);
    let converter = available(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    assert_eq!(converter.backend(), ConverterBackend::Vips);
    assert_eq!(converter.location(), ProgramLocation::Bundled);
    assert_eq!(converter.program(), program);
}

#[test]
fn windows_bundle_uses_the_exe_name() {
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Windows);
    assert_eq!(program.file_name(), Some(OsStr::new("vips.exe")));
    make_executable(&program);
    let converter = available(locate(&host(
        directory.path(),
        OperatingSystem::Windows,
        Architecture::X86_64,
    )));
    assert_eq!(converter.program(), program);
}

#[test]
fn bundled_helper_wins_over_the_dev_override() {
    let directory = tempdir().expect("tempdir");
    let bundled = bundled_path(directory.path(), OperatingSystem::Linux);
    let override_path = directory.path().join("dev-vips");
    make_executable(&bundled);
    make_executable(&override_path);
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(override_path);
    let converter = available(locate(&host));
    assert_eq!(converter.program(), bundled);
    assert_eq!(converter.location(), ProgramLocation::Bundled);
}

#[test]
fn dev_override_is_used_when_the_bundled_helper_is_missing() {
    let directory = tempdir().expect("tempdir");
    let override_path = directory.path().join("dev-vips");
    make_executable(&override_path);
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(override_path.clone());
    let converter = available(locate(&host));
    assert_eq!(converter.program(), override_path);
    assert_eq!(converter.location(), ProgramLocation::DevOverride);
}

#[test]
fn missing_bundled_helper_reports_the_expected_path() {
    let directory = tempdir().expect("tempdir");
    let reason = unavailable(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    assert_eq!(
        reason,
        UnavailableReason::MissingProgram {
            location: ProgramLocation::Bundled,
            path: bundled_path(directory.path(), OperatingSystem::Linux),
        }
    );
}

#[cfg(unix)]
#[test]
fn non_executable_bundled_helper_is_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Linux);
    fs::create_dir_all(program.parent().expect("program parent")).expect("mkdir helpers");
    fs::write(&program, b"not executable").expect("write file");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).expect("chmod");
    let reason = unavailable(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    assert_eq!(
        reason,
        UnavailableReason::NotExecutable {
            location: ProgramLocation::Bundled,
            path: program,
        }
    );
}

#[cfg(unix)]
#[test]
fn owner_without_execute_is_unavailable_and_uses_a_valid_override() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return;
    }
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Linux);
    fs::create_dir_all(program.parent().expect("program parent")).expect("mkdir helpers");
    fs::write(&program, b"#!/bin/sh\nexit 0\n").expect("write file");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o641)).expect("chmod");
    let reason = unavailable(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    assert_eq!(
        reason,
        UnavailableReason::NotExecutable {
            location: ProgramLocation::Bundled,
            path: program.clone(),
        }
    );
    let override_path = directory.path().join("dev-vips");
    make_executable(&override_path);
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(override_path.clone());
    let converter = available(locate(&host));
    assert_eq!(converter.program(), override_path);
    assert_eq!(converter.location(), ProgramLocation::DevOverride);
}

#[cfg(unix)]
#[test]
fn non_executable_override_reports_the_override() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().expect("tempdir");
    let override_path = directory.path().join("dev-vips");
    fs::write(&override_path, b"not executable").expect("write file");
    fs::set_permissions(&override_path, fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(override_path.clone());
    let reason = unavailable(locate(&host));
    assert_eq!(
        reason,
        UnavailableReason::NotExecutable {
            location: ProgramLocation::DevOverride,
            path: override_path,
        }
    );
}

#[test]
fn directory_at_the_helper_path_is_not_a_program() {
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Linux);
    fs::create_dir_all(program.parent().expect("program parent")).expect("mkdir helpers");
    fs::create_dir(&program).expect("mkdir vips");
    let reason = unavailable(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    assert!(matches!(
        reason,
        UnavailableReason::NotAFile {
            location: ProgramLocation::Bundled,
            ..
        }
    ));
}

#[test]
fn unsupported_targets_report_unsupported_platform() {
    for (os, arch) in [
        (OperatingSystem::Linux, Architecture::Other),
        (OperatingSystem::Windows, Architecture::Aarch64),
        (OperatingSystem::Other, Architecture::X86_64),
    ] {
        let directory = tempdir().expect("tempdir");
        let reason = unavailable(locate(&host(directory.path(), os, arch)));
        assert_eq!(reason, UnavailableReason::UnsupportedPlatform { os, arch });
    }
}

#[test]
fn macos_uses_the_system_sips() {
    let directory = tempdir().expect("tempdir");
    let sips = directory.path().join("sips");
    make_executable(&sips);
    let converter = available(locate_with_sips(
        &host(directory.path(), OperatingSystem::MacOs, Architecture::X86_64),
        &sips,
    ));
    assert_eq!(converter.backend(), ConverterBackend::Sips);
    assert_eq!(converter.location(), ProgramLocation::System);
    assert_eq!(converter.program(), sips);
}

#[test]
fn macos_ignores_the_dev_override() {
    let directory = tempdir().expect("tempdir");
    let sips = directory.path().join("sips");
    let override_path = directory.path().join("dev-vips");
    make_executable(&sips);
    make_executable(&override_path);
    let mut host = host(directory.path(), OperatingSystem::MacOs, Architecture::Aarch64);
    host.dev_override = Some(override_path);
    let converter = available(locate_with_sips(&host, &sips));
    assert_eq!(converter.backend(), ConverterBackend::Sips);
    assert_eq!(converter.program(), sips);
}

#[test]
fn macos_without_sips_is_unavailable() {
    let directory = tempdir().expect("tempdir");
    let sips = directory.path().join("missing-sips");
    let reason = unavailable(locate_with_sips(
        &host(directory.path(), OperatingSystem::MacOs, Architecture::Aarch64),
        &sips,
    ));
    assert_eq!(
        reason,
        UnavailableReason::MissingProgram {
            location: ProgramLocation::System,
            path: sips,
        }
    );
}

#[test]
fn relative_executable_is_refused() {
    let mut host = host(Path::new(""), OperatingSystem::Linux, Architecture::X86_64);
    host.executable = PathBuf::from("ente-desktop");
    let reason = unavailable(locate(&host));
    assert_eq!(
        reason,
        UnavailableReason::UnknownExecutable {
            error: std::io::ErrorKind::InvalidInput,
        }
    );
}

#[test]
fn bundled_helper_wins_over_a_relative_override() {
    let directory = tempdir().expect("tempdir");
    let bundled = bundled_path(directory.path(), OperatingSystem::Linux);
    make_executable(&bundled);
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(PathBuf::from("vips"));
    let converter = available(locate(&host));
    assert_eq!(converter.program(), bundled);
}

#[test]
fn relative_override_is_refused() {
    let directory = tempdir().expect("tempdir");
    let mut host = host(directory.path(), OperatingSystem::Linux, Architecture::X86_64);
    host.dev_override = Some(PathBuf::from("vips"));
    let reason = unavailable(locate(&host));
    assert_eq!(
        reason,
        UnavailableReason::RelativeOverride {
            path: PathBuf::from("vips")
        }
    );
}

#[test]
fn slice_10_hook_builds_the_upstream_vips_command() {
    let directory = tempdir().expect("tempdir");
    let program = bundled_path(directory.path(), OperatingSystem::Linux);
    make_executable(&program);
    let converter = available(locate(&host(
        directory.path(),
        OperatingSystem::Linux,
        Architecture::X86_64,
    )));
    let input = directory.path().join("input.heic");
    let output = directory.path().join("output.jpeg");
    let command = converter.conversion_command(&input, &output);
    assert_eq!(command.get_program(), program.as_os_str());
    let args: Vec<&OsStr> = command.get_args().collect();
    assert_eq!(args, vec![OsStr::new("copy"), input.as_os_str(), output.as_os_str(),]);
}

#[test]
fn slice_10_hook_builds_the_upstream_sips_command() {
    let directory = tempdir().expect("tempdir");
    let sips = directory.path().join("sips");
    make_executable(&sips);
    let converter = available(locate_with_sips(
        &host(directory.path(), OperatingSystem::MacOs, Architecture::X86_64),
        &sips,
    ));
    let input = directory.path().join("input.heic");
    let output = directory.path().join("output.jpeg");
    let command = converter.conversion_command(&input, &output);
    assert_eq!(command.get_program(), sips.as_os_str());
    let args: Vec<&OsStr> = command.get_args().collect();
    assert_eq!(
        args,
        vec![
            OsStr::new("-s"),
            OsStr::new("format"),
            OsStr::new("jpeg"),
            input.as_os_str(),
            OsStr::new("--out"),
            output.as_os_str(),
        ]
    );
}
