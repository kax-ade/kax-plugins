//! Optional Toolbox origin checks at native side-effect admission. Not an OS sandbox.
use crate::asset_studio::{native_files, StudioError};
use serde_json::Value;
use std::path::{Component, Path};
fn changed() -> StudioError {
    StudioError::new(
        "TOOLBOX_SOURCE_CHANGED",
        "The reviewed physical game or manifest changed. Review the request again.",
    )
}
pub(crate) fn check(workspace: &Path, params: &Value) -> Result<(), StudioError> {
    let Some(expected) = params.get("expectedToolboxCustody") else {
        return Ok(());
    };
    let game = expected["game"].as_str().ok_or_else(changed)?;
    let relative = Path::new(game);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || game.contains(['\\', '\0', ':'])
        || game.len() > 512
    {
        return Err(changed());
    }
    let canonical = std::fs::canonicalize(workspace).map_err(|_| changed())?;
    if canonical.to_str() != expected["workspace"].as_str() {
        return Err(changed());
    }
    let mut directory = canonical.clone();
    for part in relative.components() {
        directory.push(part);
        let m = std::fs::symlink_metadata(&directory).map_err(|_| changed())?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(changed());
        }
    }
    for (path, key) in [
        (&canonical, "workspaceIdentity"),
        (&directory, "gameIdentity"),
    ] {
        check_directory_identity(path, &expected[key])?;
    }
    let manifest = native_files::read(&canonical, &relative.join(".cadre-game.json"), 128 * 1024)?;
    if expected["manifestSha256"] != crate::gear_zero_api::digest(&manifest) {
        return Err(changed());
    }
    Ok(())
}

fn check_directory_identity(path: &Path, identity: &Value) -> Result<(), StudioError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| changed())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(changed());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = metadata.dev().to_string();
        let inode = metadata.ino().to_string();
        if identity["dev"].as_str() != Some(device.as_str())
            || identity["ino"].as_str() != Some(inode.as_str())
        {
            return Err(changed());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let physical =
            cadre_daemon_support::win_fs::physical_identity(path).map_err(|_| changed())?;
        if !physical.is_dir {
            return Err(changed());
        }
        let device = physical.volume.to_string();
        let inode = physical.file_id.to_string();
        if identity["dev"].as_str() != Some(device.as_str())
            || identity["ino"].as_str() != Some(inode.as_str())
        {
            return Err(changed());
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = identity;
        Err(StudioError::new(
            "TOOLBOX_PLATFORM_UNSUPPORTED",
            "Toolbox physical-origin dispatch is currently supported on macOS, Linux, and Windows.",
        ))
    }
}
#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use serde_json::json;
    fn expected(root: &Path) -> Value {
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            let m = std::fs::metadata(root).unwrap();
            (m.dev().to_string(), m.ino().to_string())
        };
        #[cfg(windows)]
        let (dev, ino) = {
            let id = cadre_daemon_support::win_fs::physical_identity(root).unwrap();
            (id.volume.to_string(), id.file_id.to_string())
        };
        json!({"expectedToolboxCustody":{"game":"","workspace":root.to_str().unwrap(),"workspaceIdentity":{"dev":dev,"ino":ino},"gameIdentity":{"dev":dev,"ino":ino},"manifestSha256":crate::gear_zero_api::digest(b"manifest")}})
    }
    #[test]
    fn replaced_same_path_directory_and_changed_manifest_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("game");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join(".cadre-game.json"), b"manifest").unwrap();
        let params = expected(&root);
        check(&root, &params).unwrap();
        std::fs::write(root.join(".cadre-game.json"), b"changed").unwrap();
        assert!(check(&root, &params).is_err());
        std::fs::rename(&root, temp.path().join("old")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join(".cadre-game.json"), b"manifest").unwrap();
        assert!(check(&root, &params).is_err());
    }
}
