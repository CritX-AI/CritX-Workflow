use super::{checked_linker, same_directory};
use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Globalization::lstrlenW,
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
            SHGetKnownFolderPath,
        },
    },
    core::GUID,
};

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let mut ptr = null_mut();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: read a fixed machine known folder from the shell"
    )]
    // SAFETY: the shell initializes the out-pointer; on success it owns a NUL-terminated
    // UTF-16 path. Copy it before freeing the shell allocation (also on failure).
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, null_mut(), &raw mut ptr);
        let path = if hr >= 0 && !ptr.is_null() {
            let units = std::slice::from_raw_parts(ptr, lstrlenW(ptr) as usize);
            Some(PathBuf::from(OsString::from_wide(units)))
        } else {
            None
        };
        CoTaskMemFree(ptr.cast());
        path.filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other(format!("SHGetKnownFolderPath: HRESULT {hr:#010x}")))
    }
}

// In the pinned library only the vswhere fallback asks for ProgramFiles(x86).
// Run that probe ourselves: its Command otherwise inherits the process environment,
// including ProgramData, which the library's EnvGetter cannot set for it.
struct SetupProbe;

impl find_msvc_tools::EnvGetter for SetupProbe {
    fn get_env(&self, _name: &'static str) -> Option<find_msvc_tools::Env> {
        None
    }
}

fn vswhere(programs: &[io::Result<PathBuf>; 2], target: &str) -> io::Result<PathBuf> {
    let installer = programs
        .iter()
        .flatten()
        .find_map(|root| {
            let exe = root
                .join(r"Microsoft Visual Studio\Installer\vswhere.exe")
                .canonicalize()
                .ok()?;
            (exe.is_file()
                && exe.file_name()?.eq_ignore_ascii_case("vswhere.exe")
                && exe.ancestors().skip(1).any(|dir| same_directory(dir, root)))
            .then_some(exe)
        })
        .ok_or_else(|| {
            io::Error::other("installer's vswhere.exe not found in machine program directories")
        })?;
    let mut command = Command::new(&installer);
    command
        .env_clear()
        .env("ProgramData", known_folder(&FOLDERID_ProgramData)?)
        .current_dir(
            installer
                .parent()
                .ok_or_else(|| io::Error::other("vswhere has no directory"))?,
        );
    for (name, folder) in ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .zip(programs)
    {
        if let Ok(path) = folder {
            command.env(name, path);
        }
    }
    let component = if target == "arm64" {
        "ARM64"
    } else {
        "x86.x64"
    };
    let output = command
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            &format!("Microsoft.VisualStudio.Component.VC.Tools.{component}"),
            "-utf8",
            "-nologo",
            "-find",
            &format!(r"VC\Tools\MSVC\*\bin\Host*\{target}\link.exe"),
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{}: {}",
            installer.display(),
            output.status
        )));
    }
    let mut result = Err(io::Error::other(format!(
        "{} returned no {target} link.exe",
        installer.display()
    )));
    for line in std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .trim_start_matches('\u{feff}')
        .lines()
    {
        let link = Path::new(line);
        if link.is_absolute() && link.is_file() {
            result = checked_linker(link, target);
            if result.is_ok() {
                break;
            }
        }
    }
    result
}

pub(super) struct HelperSetup {
    pub(super) programs: [io::Result<PathBuf>; 2],
    pub(super) linker: io::Result<PathBuf>,
}

impl HelperSetup {
    pub(super) fn discover() -> Self {
        let programs = [&FOLDERID_ProgramFilesX86, &FOLDERID_ProgramFiles].map(known_folder);
        let linker = (|| {
            let (arch, target) = match crate::HOST {
                "x86_64-pc-windows-msvc" => ("x86_64", "x64"),
                "i686-pc-windows-msvc" => ("i686", "x86"),
                "aarch64-pc-windows-msvc" => ("aarch64", "arm64"),
                host => return Err(io::Error::other(format!("unsupported MSVC host: {host}"))),
            };
            if let Some(tool) = find_msvc_tools::find_tool_with_env(arch, "link.exe", &SetupProbe)
                && let Ok(dir) = checked_linker(tool.path(), target)
            {
                return Ok(dir);
            }
            vswhere(&programs, target)
        })();
        Self {
            linker,
            programs: programs.map(|p| p.and_then(|p| p.canonicalize())),
        }
    }

    #[cfg(test)]
    pub(super) fn fixture(linker: io::Result<PathBuf>, program: Option<&Path>) -> Self {
        Self {
            linker,
            programs: [program, None].map(|p| {
                p.ok_or_else(|| io::Error::other("no program directory in fixture"))?
                    .canonicalize()
            }),
        }
    }
}
