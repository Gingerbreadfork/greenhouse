//! Installing an update where the updater's own way does not work. An rpm
//! from the releases carries no OpenPGP signature, and rpm turns such a
//! package away unless it is told not to look for one.

use tauri::ipc::Channel;

/// Installs the newest release when Greenhouse came as an rpm, and says
/// whether it did. Every other kind of install is left to the updater.
#[tauri::command]
pub async fn install_rpm_update(
    app: tauri::AppHandle,
    on_progress: Channel<f64>,
) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        rpm::install(app, on_progress).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (app, on_progress);
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
mod rpm {
    use std::os::unix::fs::DirBuilderExt;
    use std::path::Path;
    use std::process::Command;

    use tauri::ipc::Channel;
    use tauri::utils::config::BundleType;
    use tauri::utils::platform::bundle_type;
    use tauri_plugin_updater::UpdaterExt;

    pub async fn install(app: tauri::AppHandle, on_progress: Channel<f64>) -> Result<bool, String> {
        // A Flatpak has no updater to ask.
        if crate::flatpak::app_id().is_some() || bundle_type() != Some(BundleType::Rpm) {
            return Ok(false);
        }
        let update = app
            .updater()
            .map_err(text)?
            .check()
            .await
            .map_err(text)?
            .ok_or("There is no newer release to install")?;

        let mut got = 0u64;
        // The download is checked against Greenhouse's own signing key.
        let package = update
            .download(
                |chunk, total| {
                    got += chunk as u64;
                    if let Some(total) = total.filter(|total| *total > 0) {
                        let _ = on_progress.send((got as f64 / total as f64).min(1.0));
                    }
                },
                || {},
            )
            .await
            .map_err(text)?;

        tokio::task::spawn_blocking(move || install_package(&package))
            .await
            .map_err(text)??;
        Ok(true)
    }

    fn text(error: impl std::fmt::Display) -> String {
        error.to_string()
    }

    /// Writes the package where only this user can change it, and installs it.
    fn install_package(package: &[u8]) -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("greenhouse-update-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("Could not make a folder for the download: {e}"))?;
        let path = dir.join("greenhouse.rpm");
        let done = std::fs::write(&path, package)
            .map_err(|e| format!("Could not save the download: {e}"))
            .and_then(|()| run(&path));
        let _ = std::fs::remove_dir_all(&dir);
        done
    }

    /// Runs rpm as root through pkexec, which asks for the password.
    fn run(package: &Path) -> Result<(), String> {
        let output = Command::new("pkexec")
            .args(["rpm", "-U", "--nosignature"])
            .arg(package)
            .output()
            .map_err(|e| format!("pkexec could not be started: {e}"))?;
        if output.status.success() {
            return Ok(());
        }
        Err(failure(
            output.status.code(),
            &String::from_utf8_lossy(&output.stderr),
        ))
    }

    /// What went wrong, from how pkexec ended and what rpm said.
    fn failure(code: Option<i32>, stderr: &str) -> String {
        match code {
            Some(126) => "The password prompt was closed".into(),
            Some(127) => "The password was not accepted".into(),
            _ => stderr
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "rpm could not install the package".into()),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn says_what_rpm_said() {
            let said = "\tpackage greenhouse-0:0.7.1-1.x86_64 is already installed\n\n";
            assert_eq!(
                failure(Some(1), said),
                "package greenhouse-0:0.7.1-1.x86_64 is already installed"
            );
            assert_eq!(failure(Some(2), ""), "rpm could not install the package");
        }

        #[test]
        fn tells_a_closed_prompt_from_a_wrong_password() {
            assert_eq!(failure(Some(126), "ignored"), "The password prompt was closed");
            assert_eq!(failure(Some(127), ""), "The password was not accepted");
        }
    }
}
