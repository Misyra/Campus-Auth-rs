//! 在便携目录按需部署 macOS 通知助手，并等待系统接收投递请求。

use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::{process::Stdio, time::Duration};

#[cfg(not(test))]
use tokio::io::AsyncWriteExt;

const INFO_PLIST: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/CampusAuthNotification.app/Contents/Info.plist"
));
const APP_ICON: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/CampusAuthNotification.app/Contents/Resources/CampusAuth.icns"
));
const CODE_RESOURCES: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/CampusAuthNotification.app/Contents/_CodeSignature/CodeResources"
));
const EXECUTABLE: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/CampusAuthNotification.app/Contents/MacOS/campus-auth-notification"
));

fn install_file(dir: &Path, name: &str, contents: &[u8], mode: u32) -> io::Result<PathBuf> {
    let path = dir.join(name);
    if std::fs::read(&path).is_ok_and(|current| current == contents)
        && std::fs::metadata(&path).is_ok_and(|meta| meta.permissions().mode() & 0o777 == mode)
    {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(contents)?;
    staged
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    // 先为临时文件设置完整内容与权限，再替换目标；并发发送可安全复用等同的包内容。
    staged.persist(&path)?;
    Ok(path)
}

fn prepare(base: &Path) -> io::Result<PathBuf> {
    let contents = crate::utils::paths::env_dir(base).join("CampusAuthNotification.app/Contents");
    install_file(&contents, "Info.plist", INFO_PLIST, 0o644)?;
    install_file(
        &contents.join("Resources"),
        "CampusAuth.icns",
        APP_ICON,
        0o644,
    )?;
    install_file(
        &contents.join("_CodeSignature"),
        "CodeResources",
        CODE_RESOURCES,
        0o644,
    )?;
    install_file(
        &contents.join("MacOS"),
        "campus-auth-notification",
        EXECUTABLE,
        0o755,
    )
}

fn result_message(code: Option<i32>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(2) => Err("尚未授权 macOS 系统通知，请在设置中点击「测试发送」并允许通知".into()),
        Some(3) => Err("macOS 已拒绝「认证喵」的通知权限，请前往「系统设置 → 通知」开启".into()),
        Some(4) => {
            Err("macOS 的通知横幅和通知中心均已关闭，请检查「系统设置 → 通知 → 认证喵」".into())
        }
        Some(6) => Err("macOS 无法注册通知助手，请确认便携目录可访问并已登录桌面".into()),
        _ => Err("macOS 未能接收系统通知，请确认当前用户已登录桌面".into()),
    }
}

/// 仅在用户手动测试时申请权限；自动推送缺少权限时直接返回错误。
#[cfg(not(test))]
pub(super) async fn send(
    base: &Path,
    title: &str,
    body: &str,
    timeout: Duration,
    request_permission: bool,
) -> Result<(), String> {
    let base = base.to_path_buf();
    let payload = serde_json::json!({ "title": title, "body": body, "request_permission": request_permission });
    tokio::time::timeout(timeout, async {
        let executable = tokio::task::spawn_blocking(move || prepare(&base))
            .await
            .map_err(|_| "准备 macOS 通知助手时异常终止".to_string())?
            .map_err(|error| format!("无法准备 macOS 通知助手: {error}"))?;
        let mut child = tokio::process::Command::new(executable)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("无法启动 macOS 通知助手: {error}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload.to_string().as_bytes())
                .await
                .map_err(|error| format!("无法提交 macOS 通知内容: {error}"))?;
        }
        let status = child
            .wait()
            .await
            .map_err(|error| format!("无法取得 macOS 通知结果: {error}"))?;
        result_message(status.code())
    })
    .await
    .map_err(|_| {
        if request_permission {
            "macOS 通知超时。如果系统正在请求授权，请允许后再测试".to_string()
        } else {
            "macOS 系统通知超时".to_string()
        }
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缓存存在但助手不完整时，下一次发送应补齐原始包与执行权限。
    #[test]
    fn repairs_incomplete_bundle() {
        let base = tempfile::tempdir().unwrap();
        let executable = prepare(base.path()).unwrap();
        let contents = executable.parent().unwrap().parent().unwrap();
        let resources = contents.join("_CodeSignature/CodeResources");
        let icon = contents.join("Resources/CampusAuth.icns");
        std::fs::remove_file(&resources).unwrap();
        std::fs::remove_file(&icon).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(prepare(base.path()).unwrap(), executable);
        assert_eq!(std::fs::read(&executable).unwrap(), EXECUTABLE);
        assert_eq!(std::fs::read(resources).unwrap(), CODE_RESOURCES);
        assert_eq!(std::fs::read(icon).unwrap(), APP_ICON);
        assert_eq!(
            std::fs::metadata(executable).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    /// 权限拒绝和未显示状态必须作为失败回执返回。
    #[test]
    fn reports_permission_and_delivery_failures() {
        assert!(result_message(Some(0)).is_ok());
        assert!(result_message(Some(2)).unwrap_err().contains("尚未授权"));
        assert!(result_message(Some(3)).unwrap_err().contains("已拒绝"));
        assert!(result_message(Some(4)).unwrap_err().contains("均已关闭"));
        assert!(result_message(Some(6)).unwrap_err().contains("无法注册"));
        assert!(result_message(None).is_err());
    }
}
