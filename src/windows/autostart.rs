//! "Start with Windows": the same Startup folder shortcut that scripts/install.ps1 makes.

use std::{fs, path::PathBuf};

use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, IPersistFile,
        },
        UI::Shell::{
            FOLDERID_Startup, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
        },
    },
    core::{HSTRING, Interface, Result, w},
};

fn shortcut() -> Result<PathBuf> {
    // SAFETY: the returned string is copied and then freed as the API requires.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None)?;
        let folder = path.to_string();
        CoTaskMemFree(Some(path.0 as _));
        Ok(PathBuf::from(folder?).join("Crosshair.lnk"))
    }
}

pub fn enabled() -> bool {
    shortcut().is_ok_and(|p| p.exists())
}

pub fn set(on: bool) -> Result<()> {
    let path = shortcut()?;
    if !on {
        return Ok(fs::remove_file(path)?);
    }
    let exe = std::env::current_exe()?;
    // SAFETY: COM is initialized on this thread first; repeating that is harmless.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_path()))?;
        link.SetArguments(w!("--overlay"))?;
        link.SetDescription(w!("Crosshair overlay"))?;
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(path.as_path()), true)
    }
}
