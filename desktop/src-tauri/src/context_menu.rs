//! Explorer context-menu registration (HKCU, no administrator).

use std::path::Path;

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const COPY_IMAGE_KEY: &str = r"Software\Classes\SystemFileAssociations\image\shell\AirLoomCopyImage";
const SEND_FILE_KEY: &str = r"Software\Classes\*\shell\AirLoomSend";

pub fn is_registered() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey(COPY_IMAGE_KEY).is_ok() && hkcu.open_subkey(SEND_FILE_KEY).is_ok()
}

pub fn register(exe: &Path) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let exe_display = exe.display().to_string();
    let exe_quoted = format!("\"{exe_display}\"");

    let (key, _) = hkcu
        .create_subkey(COPY_IMAGE_KEY)
        .map_err(|err| err.to_string())?;
    key.set_value("MUIVerb", &"复制到手机剪贴板")
        .map_err(|err| err.to_string())?;
    key.set_value("Icon", &exe_display)
        .map_err(|err| err.to_string())?;
    key.set_value("MultiSelectModel", &"Single")
        .map_err(|err| err.to_string())?;
    let (command, _) = hkcu
        .create_subkey(format!(r"{COPY_IMAGE_KEY}\command"))
        .map_err(|err| err.to_string())?;
    command
        .set_value("", &format!("{exe_quoted} --copy-image-to-phone \"%1\""))
        .map_err(|err| err.to_string())?;

    let (key, _) = hkcu
        .create_subkey(SEND_FILE_KEY)
        .map_err(|err| err.to_string())?;
    key.set_value("MUIVerb", &"发送到手机")
        .map_err(|err| err.to_string())?;
    key.set_value("Icon", &exe_display)
        .map_err(|err| err.to_string())?;
    key.set_value("MultiSelectModel", &"Single")
        .map_err(|err| err.to_string())?;
    let (command, _) = hkcu
        .create_subkey(format!(r"{SEND_FILE_KEY}\command"))
        .map_err(|err| err.to_string())?;
    command
        .set_value("", &format!("{exe_quoted} --send-to-phone \"%1\""))
        .map_err(|err| err.to_string())?;
    Ok(())
}

pub fn unregister() -> Result<(), String> {
    delete_tree(COPY_IMAGE_KEY)?;
    delete_tree(SEND_FILE_KEY)?;
    Ok(())
}

fn delete_tree(path: &str) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Some((parent, name)) = path.rsplit_once('\\') else {
        return Ok(());
    };
    if let Ok(key) = hkcu.open_subkey(parent) {
        let _ = key.delete_subkey_all(name);
    }
    Ok(())
}
